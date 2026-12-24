//! Every query of the activity tables. What `/stats` reads is in `read`.

use chrono::{DateTime, Utc};
use poise::serenity_prelude as serenity;
use serenity::{ChannelId, GuildId, UserId};
use sqlx::{PgPool, Postgres, Transaction};

use super::chat::Place;

pub mod read;

/// The parts of a message that are kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Post {
    pub message_id: i64,
    pub user_id: i64,
    pub sent_at: DateTime<Utc>,
}

impl From<&serenity::Message> for Post {
    fn from(message: &serenity::Message) -> Self {
        Post {
            message_id: id(message.id),
            user_id: id(message.author.id),
            // Read from the id, so that live and old messages get the same value.
            sent_at: *message.id.created_at(),
        }
    }
}

/// A stay in a voice channel that is over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PastSession {
    pub user_id: UserId,
    pub channel_id: ChannelId,
    pub started_at: DateTime<Utc>,
    pub ended_at: DateTime<Utc>,
}

/// How far reading a channel's old messages has got. See `activity_channel_history`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    pub oldest_id: i64,
    pub newest_id: i64,
    pub reached_start: bool,
}

pub struct Server {
    pub tracking_since: DateTime<Utc>,
    pub chat_history_done_at: Option<DateTime<Utc>>,
    pub voice_history_from: Option<DateTime<Utc>>,
    pub voice_history_done_at: Option<DateTime<Utc>>,
}

/// Discord ids fit in a bigint until the year 2084.
fn id(id: impl Into<u64>) -> i64 {
    id.into() as i64
}

const OPT_OUT_LOCK: i64 = 0x7a68_656e_7061_6931;

/// Start a transaction that records activity. Opting out waits for these to finish
/// and makes new ones wait, so nothing can slip in while it deletes someone's rows.
async fn begin_recording(pool: &PgPool) -> sqlx::Result<Transaction<'static, Postgres>> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock_shared($1)")
        .bind(OPT_OUT_LOCK)
        .execute(&mut *tx)
        .await?;
    Ok(tx)
}

async fn begin_opt_change(pool: &PgPool) -> sqlx::Result<Transaction<'static, Postgres>> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(OPT_OUT_LOCK)
        .execute(&mut *tx)
        .await?;
    Ok(tx)
}

/// Stop recording someone and delete everything recorded about them.
pub async fn opt_out(pool: &PgPool, user_id: i64, now: DateTime<Utc>) -> sqlx::Result<()> {
    let mut tx = begin_opt_change(pool).await?;
    sqlx::query!(
        "INSERT INTO activity_opt_outs (user_id, opted_out_at) VALUES ($1, $2)
         ON CONFLICT (user_id) DO UPDATE SET opted_out_at = $2, opted_in_at = NULL",
        user_id,
        now
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!("DELETE FROM activity_messages WHERE user_id = $1", user_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query!(
        "DELETE FROM activity_voice_sessions WHERE user_id = $1",
        user_id
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await
}

/// Record someone again from now on. Returns false if they weren't opted out.
pub async fn opt_in(pool: &PgPool, user_id: i64, now: DateTime<Utc>) -> sqlx::Result<bool> {
    let mut tx = begin_opt_change(pool).await?;
    let changed = sqlx::query!(
        "UPDATE activity_opt_outs SET opted_in_at = $2
         WHERE user_id = $1 AND opted_in_at IS NULL",
        user_id,
        now
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();
    tx.commit().await?;
    Ok(changed > 0)
}

/// Note that tracking has started in a server, unless it already had.
pub async fn add_server(pool: &PgPool, guild_id: GuildId, now: DateTime<Utc>) -> sqlx::Result<()> {
    sqlx::query!(
        "INSERT INTO activity_servers (guild_id, tracking_since) VALUES ($1, $2)
         ON CONFLICT (guild_id) DO NOTHING",
        id(guild_id),
        now
    )
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn get_server(pool: &PgPool, guild_id: GuildId) -> sqlx::Result<Option<Server>> {
    sqlx::query_as!(
        Server,
        "SELECT tracking_since, chat_history_done_at, voice_history_from, voice_history_done_at
         FROM activity_servers WHERE guild_id = $1",
        id(guild_id)
    )
    .fetch_optional(pool)
    .await
}

pub async fn add_messages(
    pool: &PgPool,
    guild_id: GuildId,
    place: Place,
    posts: &[Post],
) -> sqlx::Result<()> {
    let mut tx = begin_recording(pool).await?;
    insert_messages(&mut tx, guild_id, place, posts).await?;
    tx.commit().await
}

async fn insert_messages(
    tx: &mut Transaction<'static, Postgres>,
    guild_id: GuildId,
    place: Place,
    posts: &[Post],
) -> sqlx::Result<()> {
    let message_ids: Vec<i64> = posts.iter().map(|p| p.message_id).collect();
    let user_ids: Vec<i64> = posts.iter().map(|p| p.user_id).collect();
    let times: Vec<DateTime<Utc>> = posts.iter().map(|p| p.sent_at).collect();
    sqlx::query!(
        "INSERT INTO activity_messages
             (message_id, guild_id, channel_id, thread_id, user_id, sent_at)
         SELECT p.message_id, $1, $2, $3, p.user_id, p.sent_at
         FROM UNNEST($4::bigint[], $5::bigint[], $6::timestamptz[])
             AS p (message_id, user_id, sent_at)
         WHERE NOT EXISTS (
             SELECT FROM activity_opt_outs o
             WHERE o.user_id = p.user_id
                 AND (o.opted_in_at IS NULL OR p.sent_at < o.opted_in_at)
         )
         ON CONFLICT (message_id) DO NOTHING",
        id(guild_id),
        id(place.channel_id),
        place.thread_id.map(id),
        &message_ids,
        &user_ids,
        &times
    )
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Someone joined, moved to or left (`None`) a voice channel just now.
pub async fn change_voice_channel(
    pool: &PgPool,
    guild_id: GuildId,
    user_id: UserId,
    channel_id: Option<ChannelId>,
    now: DateTime<Utc>,
) -> sqlx::Result<()> {
    let mut tx = begin_recording(pool).await?;
    sqlx::query!(
        "UPDATE activity_voice_sessions
         SET ongoing = false, ended_exact = true, ended_at = GREATEST(ended_at, $4)
         WHERE ongoing AND guild_id = $1 AND user_id = $2
             AND channel_id IS DISTINCT FROM $3::bigint",
        id(guild_id),
        id(user_id),
        channel_id.map(id),
        now
    )
    .execute(&mut *tx)
    .await?;
    if let Some(channel_id) = channel_id {
        start_sessions(&mut tx, guild_id, &[(user_id, channel_id)], now, true).await?;
    }
    tx.commit().await
}

/// Whether the bot has seen everything in a server up to now.
#[derive(Debug, Clone, Copy)]
pub enum Before {
    Followed,
    /// It hasn't. If a lost connection is why, this is when it was last known to work.
    Gap(Option<DateTime<Utc>>),
}

/// Make the ongoing sessions match who is in voice right now. After a gap, sessions from
/// before it end where they were left, and nobody's continues.
pub async fn sync_voice(
    pool: &PgPool,
    guild_id: GuildId,
    in_voice: &[(UserId, ChannelId)],
    now: DateTime<Utc>,
    before: Before,
) -> sqlx::Result<()> {
    let mut tx = begin_recording(pool).await?;
    if let Before::Gap(lost_at) = before {
        sqlx::query!(
            "UPDATE activity_voice_sessions
             SET ongoing = false, ended_at = GREATEST(started_at, LEAST(ended_at, $2))
             WHERE ongoing AND guild_id = $1",
            id(guild_id),
            lost_at
        )
        .execute(&mut *tx)
        .await?;
    } else {
        let (user_ids, channel_ids) = unzip(in_voice);
        sqlx::query!(
            "UPDATE activity_voice_sessions s
             SET ended_at = GREATEST(ended_at, $4),
                 ongoing = EXISTS (
                     SELECT FROM UNNEST($2::bigint[], $3::bigint[]) AS v (user_id, channel_id)
                     WHERE v.user_id = s.user_id AND v.channel_id = s.channel_id
                 )
             WHERE ongoing AND guild_id = $1",
            id(guild_id),
            &user_ids,
            &channel_ids,
            now
        )
        .execute(&mut *tx)
        .await?;
    }
    start_sessions(&mut tx, guild_id, in_voice, now, false).await?;
    tx.commit().await
}

/// End what was ongoing in servers that are no longer recorded, at the last time it was seen.
pub async fn end_sessions_elsewhere(pool: &PgPool, recorded: &[GuildId]) -> sqlx::Result<()> {
    let recorded: Vec<i64> = recorded.iter().map(|g| id(*g)).collect();
    sqlx::query!(
        "UPDATE activity_voice_sessions SET ongoing = false
         WHERE ongoing AND guild_id <> ALL($1)",
        &recorded
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// Does nothing for someone who already has an ongoing session.
async fn start_sessions(
    tx: &mut Transaction<'static, Postgres>,
    guild_id: GuildId,
    in_voice: &[(UserId, ChannelId)],
    now: DateTime<Utc>,
    exact: bool,
) -> sqlx::Result<()> {
    let (user_ids, channel_ids) = unzip(in_voice);
    sqlx::query!(
        "INSERT INTO activity_voice_sessions
             (guild_id, channel_id, user_id, started_at, ended_at, ongoing,
              started_exact, ended_exact, source)
         SELECT $1, v.channel_id, v.user_id, $4, $4, true, $5, false, 'live'
         FROM UNNEST($2::bigint[], $3::bigint[]) AS v (user_id, channel_id)
         WHERE NOT EXISTS (
             SELECT FROM activity_opt_outs o
             WHERE o.user_id = v.user_id AND (o.opted_in_at IS NULL OR $4 < o.opted_in_at)
         )
         ON CONFLICT (guild_id, user_id) WHERE ongoing DO NOTHING",
        id(guild_id),
        &user_ids,
        &channel_ids,
        now,
        exact
    )
    .execute(&mut **tx)
    .await?;
    Ok(())
}

fn unzip(in_voice: &[(UserId, ChannelId)]) -> (Vec<i64>, Vec<i64>) {
    in_voice.iter().map(|(u, c)| (id(*u), id(*c))).unzip()
}

pub async fn get_progress(pool: &PgPool, channel_id: ChannelId) -> sqlx::Result<Option<Progress>> {
    sqlx::query_as!(
        Progress,
        "SELECT oldest_id, newest_id, reached_start FROM activity_channel_history
         WHERE channel_id = $1",
        id(channel_id)
    )
    .fetch_optional(pool)
    .await
}

/// Store a page of old messages together with how far reading has got.
pub async fn add_history(
    pool: &PgPool,
    guild_id: GuildId,
    place: Place,
    posts: &[Post],
    progress: Progress,
) -> sqlx::Result<()> {
    let mut tx = begin_recording(pool).await?;
    insert_messages(&mut tx, guild_id, place, posts).await?;
    sqlx::query!(
        "INSERT INTO activity_channel_history AS h
             (channel_id, guild_id, oldest_id, newest_id, reached_start)
         VALUES ($1, $2, $3, $4, $5)
         ON CONFLICT (channel_id) DO UPDATE
         SET oldest_id = LEAST(h.oldest_id, $3),
             newest_id = GREATEST(h.newest_id, $4),
             reached_start = h.reached_start OR $5",
        id(place.thread_id.unwrap_or(place.channel_id)),
        id(guild_id),
        progress.oldest_id,
        progress.newest_id,
        progress.reached_start
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await
}

pub async fn set_chat_history_done(
    pool: &PgPool,
    guild_id: GuildId,
    now: DateTime<Utc>,
) -> sqlx::Result<()> {
    sqlx::query!(
        "UPDATE activity_servers SET chat_history_done_at = $2
         WHERE guild_id = $1 AND chat_history_done_at IS NULL",
        id(guild_id),
        now
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// The channel that voice joins and leaves are or were posted to.
pub async fn get_voice_log_channel(
    pool: &PgPool,
    guild_id: GuildId,
) -> sqlx::Result<Option<ChannelId>> {
    let channel_id = sqlx::query_scalar!(
        "SELECT log_channel_id FROM voice_log_config WHERE guild_id = $1",
        id(guild_id)
    )
    .fetch_optional(pool)
    .await?;
    Ok(channel_id.map(|c| ChannelId::new(c as u64)))
}

/// Store the sessions rebuilt from a server's voice log, once. Anything after live
/// tracking started is left out, because that is already recorded.
pub async fn add_voice_history(
    pool: &PgPool,
    guild_id: GuildId,
    sessions: &[PastSession],
    oldest_post: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> sqlx::Result<()> {
    let mut tx = begin_recording(pool).await?;
    let first_time = sqlx::query!(
        "UPDATE activity_servers
         SET voice_history_done_at = $2, voice_history_from = LEAST($3, tracking_since)
         WHERE guild_id = $1 AND voice_history_done_at IS NULL",
        id(guild_id),
        now,
        oldest_post
    )
    .execute(&mut *tx)
    .await?
    .rows_affected()
        > 0;
    if !first_time {
        return Ok(());
    }
    let user_ids: Vec<i64> = sessions.iter().map(|s| id(s.user_id)).collect();
    let channel_ids: Vec<i64> = sessions.iter().map(|s| id(s.channel_id)).collect();
    let starts: Vec<DateTime<Utc>> = sessions.iter().map(|s| s.started_at).collect();
    let ends: Vec<DateTime<Utc>> = sessions.iter().map(|s| s.ended_at).collect();
    sqlx::query!(
        "INSERT INTO activity_voice_sessions
             (guild_id, channel_id, user_id, started_at, ended_at, ongoing,
              started_exact, ended_exact, source)
         SELECT $1, v.channel_id, v.user_id, v.started_at,
             LEAST(v.ended_at, a.tracking_since), false,
             true, v.ended_at <= a.tracking_since, 'voice_log'
         FROM UNNEST($2::bigint[], $3::bigint[], $4::timestamptz[], $5::timestamptz[])
             AS v (channel_id, user_id, started_at, ended_at)
         JOIN activity_servers a ON a.guild_id = $1 AND v.started_at < a.tracking_since
         WHERE NOT EXISTS (
             SELECT FROM activity_opt_outs o
             WHERE o.user_id = v.user_id
                 AND (o.opted_in_at IS NULL OR v.started_at < o.opted_in_at)
         )",
        id(guild_id),
        &channel_ids,
        &user_ids,
        &starts,
        &ends
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await
}

#[cfg(test)]
mod tests;
