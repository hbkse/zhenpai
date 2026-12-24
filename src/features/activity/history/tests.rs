//! Runs the real requests against a stand-in for Discord's API.

use std::sync::{Arc, Mutex};

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::{Json, Router, routing::get};
use chrono::{TimeDelta, TimeZone};
use serde_json::{Value, json};

use super::*;
use crate::features::voice_logging::describe_change;

const GUILD: u64 = 1;
const CHANNEL: u64 = 5;
const BOT: u64 = 99;

/// The id of a message sent `seconds` after an arbitrary start.
fn message_id(seconds: i64) -> u64 {
    ((start() + TimeDelta::seconds(seconds)).timestamp_millis() as u64 - 1_420_070_400_000) << 22
}

fn start() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap()
}

fn message(id: u64, author: u64) -> Value {
    json!({
        "id": id.to_string(), "channel_id": CHANNEL.to_string(), "type": 0,
        "author": {
            "id": author.to_string(), "username": "someone", "discriminator": "0",
            "avatar": null, "bot": author == BOT
        },
        "content": "secret", "timestamp": "2026-01-01T00:00:00Z", "edited_timestamp": null,
        "tts": false, "mention_everyone": false, "mentions": [], "mention_roles": [],
        "attachments": [], "embeds": [], "pinned": false
    })
}

fn channel(id: u64, kind: u8, last_message_id: Option<u64>) -> Value {
    json!({
        "id": id.to_string(), "guild_id": GUILD.to_string(), "type": kind, "name": "general",
        "position": 0, "permission_overwrites": [], "nsfw": false,
        "last_message_id": last_message_id.map(|id| id.to_string())
    })
}

fn thread(id: u64, archived_at: DateTime<Utc>) -> Value {
    let mut thread = channel(id, 11, Some(id));
    thread["parent_id"] = json!(CHANNEL.to_string());
    thread["thread_metadata"] = json!({
        "archived": true, "auto_archive_duration": 60, "locked": false,
        "archive_timestamp": archived_at.to_rfc3339()
    });
    thread
}

#[derive(Default)]
struct Discord {
    messages: Vec<Value>,
    threads: Vec<Value>,
    /// The API answers this many requests, then breaks.
    requests_left: usize,
    status: StatusCode,
}

type Shared = Arc<Mutex<Discord>>;
type Params = Query<HashMap<String, String>>;

fn id_of(message: &Value) -> u64 {
    message["id"].as_str().unwrap().parse().unwrap()
}

impl Discord {
    fn count_request(&mut self) -> Result<(), StatusCode> {
        self.requests_left = self.requests_left.checked_sub(1).ok_or(self.status)?;
        Ok(())
    }
}

async fn get_messages(
    State(discord): State<Shared>,
    Path(_): Path<u64>,
    Query(params): Params,
) -> Result<Json<Vec<Value>>, StatusCode> {
    let mut discord = discord.lock().unwrap();
    discord.count_request()?;
    let bound = |name: &str| params.get(name).map(|v| v.parse::<u64>().unwrap());
    let limit: usize = params["limit"].parse().unwrap();
    let mut found = discord.messages.clone();
    found.sort_by_key(id_of);
    if let Some(after) = bound("after") {
        found.retain(|m| id_of(m) > after);
        found.truncate(limit);
        found.reverse();
    } else {
        found.retain(|m| bound("before").is_none_or(|before| id_of(m) < before));
        found.reverse();
        found.truncate(limit);
    }
    Ok(Json(found))
}

async fn get_threads(
    State(discord): State<Shared>,
    Query(params): Params,
) -> Result<Json<Value>, StatusCode> {
    let mut discord = discord.lock().unwrap();
    discord.count_request()?;
    let archived_at = |t: &Value| {
        let time = t["thread_metadata"]["archive_timestamp"].as_str().unwrap();
        DateTime::parse_from_rfc3339(time).unwrap()
    };
    let before = params
        .get("before")
        .map(|v| DateTime::parse_from_rfc3339(v).expect("before must be a time"));
    let mut found = discord.threads.clone();
    found.sort_by_key(|t| std::cmp::Reverse(archived_at(t)));
    found.retain(|t| before.is_none_or(|before| archived_at(t) < before));
    let limit = params["limit"].parse().unwrap();
    let has_more = found.len() > limit;
    found.truncate(limit);
    Ok(Json(
        json!({ "threads": found, "members": [], "has_more": has_more }),
    ))
}

async fn serve(discord: Discord) -> (serenity::Http, Shared) {
    let shared = Arc::new(Mutex::new(discord));
    let app = Router::new()
        .route("/api/v10/channels/{id}/messages", get(get_messages))
        .route(
            "/api/v10/channels/{id}/threads/archived/public",
            get(get_threads),
        )
        .with_state(shared.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    let http = serenity::HttpBuilder::new("token")
        .proxy(url)
        .ratelimiter_disabled(true)
        .build();
    (http, shared)
}

fn as_channel(value: Value) -> serenity::GuildChannel {
    serde_json::from_value(value).unwrap()
}

async fn stored(pool: &PgPool) -> Vec<(i64, i64, Option<i64>, i64, DateTime<Utc>)> {
    sqlx::query_as(
        "SELECT message_id, channel_id, thread_id, user_id, sent_at
         FROM activity_messages ORDER BY message_id",
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

#[sqlx::test]
async fn reads_everything_despite_a_restart(pool: PgPool) {
    // 450 messages, of which every tenth is a bot's.
    let author = |i: i64| if i % 10 == 0 { BOT } else { 7 };
    let messages = (0..450).map(|i| message(message_id(i), author(i)));
    let (http, discord) = serve(Discord {
        messages: messages.collect(),
        requests_left: 2,
        status: StatusCode::BAD_GATEWAY,
        ..Default::default()
    })
    .await;
    let general = as_channel(channel(CHANNEL, 0, Some(message_id(449))));

    assert!(read_channel(&http, &pool, &general).await.is_err());
    assert_eq!(stored(&pool).await.len(), 180);

    // While the bot is down, 150 more messages arrive.
    {
        let mut discord = discord.lock().unwrap();
        let more = (450..600).map(|i| message(message_id(i), 7));
        discord.messages.extend(more);
        // 2 pages of new messages, then the remaining 250 old ones.
        discord.requests_left = 2 + 3;
    }
    let general = as_channel(channel(CHANNEL, 0, Some(message_id(599))));
    read_channel(&http, &pool, &general).await.unwrap();
    let rows = stored(&pool).await;
    assert_eq!(rows.len(), 405 + 150);
    let first = message_id(1) as i64;
    let sent_at = start() + TimeDelta::seconds(1);
    assert_eq!(rows[0], (first, CHANNEL as i64, None, 7, sent_at));

    // Nothing is new, so this doesn't ask Discord for anything.
    assert_eq!(discord.lock().unwrap().requests_left, 0);
    read_channel(&http, &pool, &general).await.unwrap();
}

#[sqlx::test]
async fn skips_channels_it_cannot_read(pool: PgPool) {
    let (http, _) = serve(Discord {
        status: StatusCode::FORBIDDEN,
        ..Default::default()
    })
    .await;
    let secret = as_channel(channel(CHANNEL, 0, Some(message_id(0))));
    read_channel(&http, &pool, &secret).await.unwrap();
    assert_eq!(
        db::get_progress(&pool, ChannelId::new(CHANNEL))
            .await
            .unwrap(),
        None,
        "it is tried again next time"
    );
}

#[sqlx::test]
async fn finds_all_archived_threads(pool: PgPool) {
    let threads = (0..230).map(|i| thread(message_id(i), start() + TimeDelta::minutes(i)));
    let (http, _) = serve(Discord {
        threads: threads.collect(),
        messages: vec![message(message_id(0), 7)],
        requests_left: 4,
        ..Default::default()
    })
    .await;
    let found = archived_threads(&http, ChannelId::new(CHANNEL))
        .await
        .unwrap();
    assert_eq!(found.len(), 230);

    // Messages in a thread count towards its channel.
    let oldest = found.last().unwrap();
    read_channel(&http, &pool, oldest).await.unwrap();
    let rows = stored(&pool).await;
    assert_eq!(rows.len(), 1);
    assert_eq!((rows[0].1, rows[0].2), (5, Some(oldest.id.get() as i64)));
}

#[test]
fn private_threads_are_left_out() {
    let private = as_channel(channel(CHANNEL, 12, None));
    assert_eq!(place(&private), None);
}

#[tokio::test]
async fn reads_the_voice_log() {
    let ann = UserId::new(7);
    let (lounge, games) = (Some(ChannelId::new(21)), Some(ChannelId::new(22)));
    let changes = [(None, lounge), (lounge, games), (games, None)];
    let mut messages: Vec<Value> = (0..3)
        .map(|i| {
            let (before, after) = changes[i];
            let (title, description, _) = describe_change(ann, before, after).unwrap();
            let mut post = message(message_id(i as i64), BOT);
            post["embeds"] = json!([{ "title": title, "description": description }]);
            post
        })
        .collect();
    // Someone else posting the same thing, and a page's worth of chatter.
    let mut fake = messages[0].clone();
    fake["id"] = json!(message_id(3).to_string());
    fake["author"]["id"] = json!("8");
    messages.push(fake);
    messages.extend((10..120).map(|i| message(message_id(i), 7)));
    let (http, _) = serve(Discord {
        messages,
        requests_left: 2,
        ..Default::default()
    })
    .await;

    let events = voice_log(&http, ChannelId::new(CHANNEL), UserId::new(BOT))
        .await
        .unwrap();
    let expected = [0, 1, 2].map(|i| VoiceLogEvent {
        at: start() + TimeDelta::seconds(i),
        user_id: ann,
        from: changes[i as usize].0,
        to: changes[i as usize].1,
    });
    assert_eq!(events, expected);
}

#[test]
fn rebuilds_only_stays_that_fit_together() {
    let event = |seconds, user_id, from: u64, to: u64| VoiceLogEvent {
        at: start() + TimeDelta::seconds(seconds),
        user_id: UserId::new(user_id),
        from: (from > 0).then(|| ChannelId::new(from)),
        to: (to > 0).then(|| ChannelId::new(to)),
    };
    let events = [
        event(0, 7, 21, 0), // left, but when did they join?
        event(1, 7, 0, 21),
        event(2, 8, 0, 21),
        event(3, 7, 21, 22), // 7 was in 21 from 1 to 3
        event(4, 8, 0, 21),  // 8 joined again, so a leave was missed
        event(5, 8, 21, 40), // 8 was in 21 from 4 to 5
        event(6, 8, 40, 0),  // 40 is the AFK channel
        event(7, 7, 23, 0),  // left 23, but was last seen in 22
        event(8, 7, 0, 21),  // still there
    ];
    let rebuilt: Vec<_> = rebuild_sessions(&events, Some(ChannelId::new(40)))
        .iter()
        .map(|s| {
            let seconds = |t: DateTime<Utc>| (t - start()).num_seconds();
            let (from, to) = (seconds(s.started_at), seconds(s.ended_at));
            (s.user_id.get(), s.channel_id.get(), from, to)
        })
        .collect();
    assert_eq!(rebuilt, [(7, 21, 1, 3), (8, 21, 4, 5)]);
}
