use serde_json::{Value, json};
use sqlx::PgPool;

use super::*;

const SEE: u64 = Permissions::VIEW_CHANNEL.bits();

fn view(subject: Subject, tab: Tab) -> View {
    View {
        // The longest ids that Discord will have for decades.
        owner: UserId::new(9_223_372_036_854_775_807),
        subject,
        period: Period::AllTime,
        tab,
        kind: Kind::Voice,
    }
}

fn subjects() -> [Subject; 3] {
    let member = Subject::Member(UserId::new(9_223_372_036_854_775_806));
    [member, Subject::Server, Subject::Private]
}

#[test]
fn button_ids_say_what_to_show() {
    for subject in subjects() {
        for (tab, _) in TABS {
            let view = view(subject, tab);
            let id = view.id("tab");
            assert!(id.len() <= 100, "Discord's limit: {id}");
            assert_eq!(View::from_id(&id), Some(view));
        }
    }
    for id in [
        "",
        "stats:",
        "stats-optout-1",
        "stats:tab:0:server:7d:Year:Chat",
        "stats:tab:1:nobody:7d:Year:Chat",
        "stats:tab:1:server:7d:Year:Chat:more",
    ] {
        assert_eq!(View::from_id(id), None, "{id}");
    }
}

#[test]
fn a_message_never_has_the_same_button_id_twice() {
    for subject in subjects() {
        for (tab, _) in TABS {
            let rows = serde_json::to_value(view(subject, tab).buttons()).unwrap();
            let rows = rows.as_array().unwrap();
            let buttons = rows
                .iter()
                .flat_map(|r| r["components"].as_array().unwrap());
            let mut ids: Vec<&str> = buttons.map(|b| b["custom_id"].as_str().unwrap()).collect();
            let all = ids.len();
            ids.sort();
            ids.dedup();
            assert_eq!(ids.len(), all, "{subject:?} {tab:?}");
        }
    }
}

fn role(id: u64, permissions: u64) -> Value {
    json!({
        "id": id.to_string(), "guild_id": "1", "name": "role", "color": 0,
        "colors": {"primary_color": 0}, "hoist": false,
        "managed": false, "mentionable": false, "permissions": permissions.to_string(),
        "position": 0, "flags": 0
    })
}

/// A channel with permission changes as (role, allowed, denied).
fn channel(id: u64, name: &str, kind: u8, overwrites: &[(u64, u64, u64)]) -> Value {
    let overwrites: Vec<Value> = overwrites
        .iter()
        .map(|(role, allow, deny)| {
            json!({
                "id": role.to_string(), "type": 0,
                "allow": allow.to_string(), "deny": deny.to_string()
            })
        })
        .collect();
    json!({
        "id": id.to_string(), "guild_id": "1", "type": kind, "name": name, "position": 0,
        "permission_overwrites": overwrites
    })
}

/// Server 1, where role 2 is for the team and member 11 has it.
fn guild(everyone: u64, channels: Vec<Value>) -> (Guild, Member) {
    let member = json!({
        "guild_id": "1", "roles": ["2"], "joined_at": "2020-01-01T00:00:00Z",
        "deaf": false, "mute": false, "flags": 0,
        "user": {"id": "11", "username": "ann", "discriminator": "0", "avatar": null}
    });
    let guild = json!({
        "id": "1", "name": "Pretend Server", "owner_id": "99", "afk_timeout": 300,
        "verification_level": 0, "default_message_notifications": 0,
        "explicit_content_filter": 0, "features": [], "mfa_level": 0, "premium_tier": 0,
        "system_channel_flags": 0, "preferred_locale": "en-US", "nsfw_level": 0,
        "premium_progress_bar_enabled": false, "joined_at": "2020-01-01T00:00:00Z",
        "large": false, "unavailable": false, "member_count": 1, "emojis": [], "stickers": [],
        "roles": [role(1, everyone), role(2, 0)], "channels": channels, "members": [member],
        "voice_states": [], "threads": [], "presences": [], "stage_instances": [],
        "guild_scheduled_events": []
    });
    let guild: Guild = serde_json::from_value(guild).unwrap();
    let member = guild.members[&UserId::new(11)].clone();
    (guild, member)
}

#[test]
fn private_channels_are_not_public() {
    let channels = vec![
        channel(31, "general", 0, &[]),
        channel(32, "team", 0, &[(1, 0, SEE), (2, SEE, 0)]),
        channel(33, "admins", 0, &[(1, 0, SEE)]),
        // The team can't see it, but everyone else can.
        channel(34, "party", 0, &[(2, 0, SEE)]),
        channel(21, "Lounge", 2, &[]),
        channel(22, "Team Room", 2, &[(1, 0, SEE), (2, SEE, 0)]),
    ];
    let (guild, ann) = guild(SEE, channels);
    let server = Server::new(&guild, &ann);
    let mut public = server.public_channels();
    public.sort();
    assert_eq!(public, [21, 31, 34]);
    assert_eq!(server.channels[&31].name, "#general");
    assert_eq!(server.channels[&21].name, "Lounge");
    assert!(server.channels[&32].visible);
    assert!(!server.channels[&33].visible);
}

#[test]
fn a_server_can_open_single_channels() {
    let channels = vec![
        channel(31, "welcome", 0, &[(1, SEE, 0)]),
        channel(32, "general", 0, &[(2, SEE, 0)]),
    ];
    let (guild, ann) = guild(0, channels);
    assert_eq!(Server::new(&guild, &ann).public_channels(), [31]);
}

#[test]
fn channels_that_are_not_visible_have_no_name() {
    let (guild, ann) = guild(
        SEE,
        vec![
            channel(31, "general", 0, &[]),
            channel(33, "admins", 0, &[(1, 0, SEE)]),
        ],
    );
    let channels = Server::new(&guild, &ann).channels;
    let bars = channel_bars(&channels, Kind::Chat, vec![(33, 5.0), (31, 4.0), (99, 2.0)]);
    let bars: Vec<(&str, &str)> = bars.iter().map(|b| (&*b.name, &*b.label)).collect();
    assert_eq!(bars, [("#general", "4"), ("No longer visible", "7")]);
}

#[test]
fn small_channels_share_a_bar() {
    let channel = |n: i64| {
        let described = Channel {
            name: format!("#{n}"),
            public: true,
            visible: true,
        };
        (n, described)
    };
    let channels: HashMap<i64, Channel> = (1..=9).map(channel).collect();
    let rows = |n: i64| (1..=n).map(|id| (id, 10.0)).collect();
    assert_eq!(channel_bars(&channels, Kind::Chat, rows(7)).len(), 7);
    let bars = channel_bars(&channels, Kind::Chat, rows(9));
    assert_eq!(bars.len(), 7);
    assert_eq!((&*bars[6].name, &*bars[6].label), ("3 others", "30"));
}

fn utc(s: &str) -> DateTime<Utc> {
    s.parse().unwrap()
}

#[test]
fn a_span_says_when_tracking_started() {
    let today = "2026-12-24".parse().unwrap();
    let span = |period, tracked: Option<&str>| {
        let span = Span::new(period, tracked.map(utc), today);
        (span.since, span.label)
    };
    let label = |s: &str| s.to_string();
    let week = utc("2026-12-18T06:00:00Z");
    assert_eq!(span(Period::Week, None), (week, label("last 7 days")));
    assert_eq!(
        span(Period::Week, Some("2026-01-01T00:00:00Z")),
        (week, label("last 7 days"))
    );
    let tracked = "2026-12-20T15:00:00Z";
    for period in [Period::Week, Period::AllTime] {
        assert_eq!(
            span(period, Some(tracked)),
            (utc(tracked), label("since Dec 20, 2026"))
        );
    }
    assert_eq!(
        span(Period::AllTime, None),
        (DateTime::UNIX_EPOCH, label("all time"))
    );
}

#[sqlx::test]
async fn half_read_history_is_left_out(pool: PgPool) -> sqlx::Result<()> {
    let since = utc("2026-12-24T07:00:00Z");
    let log = utc("2025-09-01T00:00:00Z");
    db::add_server(&pool, GuildId::new(1), since).await?;
    let mut server = db::get_server(&pool, GuildId::new(1)).await?.unwrap();
    assert_eq!(tracked_from(&server, Kind::Chat), Some(since));
    assert_eq!(tracked_from(&server, Kind::Voice), Some(since));

    server.voice_history_from = Some(log);
    assert_eq!(tracked_from(&server, Kind::Voice), Some(since));
    server.voice_history_done_at = Some(since);
    assert_eq!(tracked_from(&server, Kind::Voice), Some(log));
    server.chat_history_done_at = Some(since);
    assert_eq!(tracked_from(&server, Kind::Chat), None);
    Ok(())
}
