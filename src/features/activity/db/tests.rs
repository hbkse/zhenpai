use chrono::{TimeDelta, TimeZone};

use super::*;

const GUILD: GuildId = GuildId::new(1);
const ANN: UserId = UserId::new(11);
const BOB: UserId = UserId::new(12);
const LOUNGE: ChannelId = ChannelId::new(21);
const GAMES: ChannelId = ChannelId::new(22);
const GENERAL: Place = Place {
    channel_id: ChannelId::new(31),
    thread_id: None,
};

/// `seconds` after an arbitrary start.
fn t(seconds: i64) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 24, 0, 0, 0).unwrap() + TimeDelta::seconds(seconds)
}

fn post(message_id: i64, user_id: UserId, seconds: i64) -> Post {
    Post {
        message_id,
        user_id: id(user_id),
        sent_at: t(seconds),
    }
}

type SessionRow = (i64, i64, DateTime<Utc>, DateTime<Utc>, bool, bool, bool);

/// Every session as "user channel start-end", with ~ at an end that isn't exact and
/// + if it's ongoing.
async fn sessions(pool: &PgPool) -> Vec<String> {
    let rows: Vec<SessionRow> = sqlx::query_as(
        "SELECT user_id, channel_id, started_at, ended_at, ongoing, started_exact, ended_exact
         FROM activity_voice_sessions ORDER BY started_at, id",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    rows.into_iter()
        .map(
            |(user, channel, start, end, ongoing, start_exact, end_exact)| {
                let mark = |exact| if exact { "" } else { "~" };
                format!(
                    "{user} {channel} {}{}-{}{}",
                    mark(start_exact),
                    (start - t(0)).num_seconds(),
                    (end - t(0)).num_seconds(),
                    if ongoing { "+" } else { mark(end_exact) },
                )
            },
        )
        .collect()
}

async fn message_ids(pool: &PgPool) -> Vec<i64> {
    sqlx::query_scalar("SELECT message_id FROM activity_messages ORDER BY message_id")
        .fetch_all(pool)
        .await
        .unwrap()
}

#[sqlx::test]
async fn records_joins_moves_and_leaves(pool: PgPool) {
    for (channel, at) in [(Some(LOUNGE), 0), (Some(GAMES), 60), (None, 90)] {
        // Twice, as during a deploy when two bots see the same event.
        for _ in 0..2 {
            change_voice_channel(&pool, GUILD, ANN, channel, t(at))
                .await
                .unwrap();
        }
    }
    assert_eq!(sessions(&pool).await, ["11 21 0-60", "11 22 60-90"]);
}

#[sqlx::test]
async fn sync_extends_ends_and_starts_sessions(pool: PgPool) {
    change_voice_channel(&pool, GUILD, ANN, Some(LOUNGE), t(0))
        .await
        .unwrap();
    sync_voice(&pool, GUILD, &[(ANN, LOUNGE)], t(15), Before::Followed)
        .await
        .unwrap();
    assert_eq!(sessions(&pool).await, ["11 21 0-15+"]);

    // Both of these events were somehow missed.
    sync_voice(&pool, GUILD, &[(BOB, LOUNGE)], t(30), Before::Followed)
        .await
        .unwrap();
    assert_eq!(sessions(&pool).await, ["11 21 0-30~", "12 21 ~30-30+"]);
}

#[sqlx::test]
async fn downtime_is_not_counted(pool: PgPool) {
    let other_guild = GuildId::new(2);
    for guild in [GUILD, other_guild] {
        change_voice_channel(&pool, guild, ANN, Some(LOUNGE), t(0))
            .await
            .unwrap();
        sync_voice(&pool, guild, &[(ANN, LOUNGE)], t(45), Before::Followed)
            .await
            .unwrap();
    }
    // The bot stops, and is back at 100. Ann is in the same channel, or is again.
    sync_voice(&pool, GUILD, &[(ANN, LOUNGE)], t(100), Before::Gap(None))
        .await
        .unwrap();
    sync_voice(&pool, other_guild, &[], t(100), Before::Gap(None))
        .await
        .unwrap();
    change_voice_channel(&pool, GUILD, ANN, None, t(120))
        .await
        .unwrap();
    assert_eq!(
        sessions(&pool).await,
        ["11 21 0-45~", "11 21 0-45~", "11 21 ~100-120"]
    );
}

#[sqlx::test]
async fn a_lost_connection_is_not_counted(pool: PgPool) {
    change_voice_channel(&pool, GUILD, ANN, Some(LOUNGE), t(0))
        .await
        .unwrap();
    // Still synced at 60 because nobody had noticed that the connection was lost after 50.
    for (at, before) in [(60, Before::Followed), (80, Before::Gap(Some(t(50))))] {
        sync_voice(&pool, GUILD, &[(ANN, LOUNGE)], t(at), before)
            .await
            .unwrap();
    }
    assert_eq!(sessions(&pool).await, ["11 21 0-50~", "11 21 ~80-80+"]);
}

#[sqlx::test]
async fn ends_sessions_in_servers_no_longer_recorded(pool: PgPool) {
    for (guild, user) in [(GUILD, ANN), (GuildId::new(2), BOB)] {
        change_voice_channel(&pool, guild, user, Some(LOUNGE), t(0))
            .await
            .unwrap();
    }
    end_sessions_elsewhere(&pool, &[GUILD]).await.unwrap();
    assert_eq!(sessions(&pool).await, ["11 21 0-0+", "12 21 0-0~"]);
}

#[sqlx::test]
async fn messages_are_stored_once(pool: PgPool) {
    add_messages(&pool, GUILD, GENERAL, &[post(1, ANN, 0)])
        .await
        .unwrap();
    add_messages(&pool, GUILD, GENERAL, &[post(1, ANN, 0), post(2, BOB, 5)])
        .await
        .unwrap();
    assert_eq!(message_ids(&pool).await, [1, 2]);
}

#[sqlx::test]
async fn opting_out_deletes_and_stops_everything(pool: PgPool) {
    let everyone = [(ANN, LOUNGE), (BOB, LOUNGE)];
    add_server(&pool, GUILD, t(0)).await.unwrap();
    add_messages(&pool, GUILD, GENERAL, &[post(1, ANN, 0), post(2, BOB, 0)])
        .await
        .unwrap();
    sync_voice(&pool, GUILD, &everyone, t(0), Before::Gap(None))
        .await
        .unwrap();

    opt_out(&pool, id(ANN), t(10)).await.unwrap();
    assert_eq!(message_ids(&pool).await, [2]);
    assert_eq!(sessions(&pool).await, ["12 21 ~0-0+"]);

    // Every way of recording something skips Ann, but not Bob.
    let old_stay = |user_id| PastSession {
        user_id,
        channel_id: GAMES,
        started_at: t(-100),
        ended_at: t(-50),
    };
    let progress = Progress {
        oldest_id: 3,
        newest_id: 4,
        reached_start: true,
    };
    let old = [post(3, ANN, -9), post(4, BOB, -8)];
    add_messages(&pool, GUILD, GENERAL, &[post(5, ANN, 20)])
        .await
        .unwrap();
    add_history(&pool, GUILD, GENERAL, &old, progress)
        .await
        .unwrap();
    sync_voice(&pool, GUILD, &everyone, t(20), Before::Followed)
        .await
        .unwrap();
    change_voice_channel(&pool, GUILD, ANN, Some(GAMES), t(20))
        .await
        .unwrap();
    let stays = [old_stay(ANN), old_stay(BOB)];
    add_voice_history(&pool, GUILD, &stays, Some(t(-100)), t(20))
        .await
        .unwrap();
    assert_eq!(message_ids(&pool).await, [2, 4]);
    assert_eq!(sessions(&pool).await, ["12 22 -100--50", "12 21 ~0-20+"]);

    // Opting back in starts from scratch: what was sent before stays out.
    assert!(opt_in(&pool, id(ANN), t(30)).await.unwrap());
    assert!(!opt_in(&pool, id(ANN), t(31)).await.unwrap());
    add_messages(&pool, GUILD, GENERAL, &[post(5, ANN, 20), post(6, ANN, 40)])
        .await
        .unwrap();
    sync_voice(&pool, GUILD, &everyone, t(45), Before::Followed)
        .await
        .unwrap();
    assert_eq!(message_ids(&pool).await, [2, 4, 6]);
    assert_eq!(
        sessions(&pool).await,
        ["12 22 -100--50", "12 21 ~0-45+", "11 21 ~45-45+"]
    );

    // And out again.
    opt_out(&pool, id(ANN), t(50)).await.unwrap();
    assert_eq!(message_ids(&pool).await, [2, 4]);
}

#[sqlx::test]
async fn voice_history_stops_where_live_tracking_starts(pool: PgPool) {
    add_server(&pool, GUILD, t(0)).await.unwrap();
    add_server(&pool, GUILD, t(500)).await.unwrap();
    let stay = |start, end| PastSession {
        user_id: ANN,
        channel_id: LOUNGE,
        started_at: t(start),
        ended_at: t(end),
    };
    let stays = [stay(-90, -60), stay(-30, 30), stay(40, 50)];
    // The second time does nothing.
    for _ in 0..2 {
        add_voice_history(&pool, GUILD, &stays, Some(t(-90)), t(60))
            .await
            .unwrap();
    }
    assert_eq!(sessions(&pool).await, ["11 21 -90--60", "11 21 -30-0~"]);
    let server = get_server(&pool, GUILD).await.unwrap().unwrap();
    assert_eq!(server.tracking_since, t(0));
    assert_eq!(server.voice_history_done_at, Some(t(60)));
}
