//! Remind me to do something in the future.
//!
//! Port of cogs/remindme. Reminders are stored with a naive UTC `remind_time`.
//! A loop checks every minute for due reminders and sends at most 5 per tick,
//! oldest first. Sending goes straight to Discord's HTTP API and never looks in
//! the cache, which is empty right after a restart and rarely knows the user.

// poise's generated parser calls `.into()` on String's `Infallible` parse
// error, which rustc >= 1.100 reports as an unreachable call.

mod db;
#[cfg(test)]
mod fixture;
mod timeparse;

use std::time::Duration;

use chrono::{LocalResult, NaiveDateTime, Offset as _, TimeZone, Timelike, Utc};
use chrono_tz::{Tz, US::Central};
use poise::serenity_prelude as serenity;
use sqlx::PgPool;

use crate::bot::{Command, Context, Data, Error};

pub use db::ReminderType;

const REMINDER_LOOP: Duration = Duration::from_secs(60);

/// Discord doesn't expose a user's timezone, so relative times assume
/// US/Central, like the Python bot.
const USER_TIMEZONE: Tz = Central;

pub fn commands() -> Vec<Command> {
    vec![testdateparse(), remind(), remindme(), remindus()]
}

pub async fn on_event(
    _ctx: &serenity::Context,
    _event: &serenity::FullEvent,
    _data: &Data,
) -> Result<(), Error> {
    Ok(())
}

pub async fn start(ctx: &serenity::Context, data: &Data) {
    let http = ctx.http.clone();
    let data = data.clone();
    tokio::spawn(async move {
        tracing::info!("Starting remindme update loop");
        let mut interval = tokio::time::interval(REMINDER_LOOP);
        loop {
            interval.tick().await;
            if let Err(e) = check_reminders(&http, &data.pool).await {
                // The Python loop stopped for good on an unexpected error; keep going instead.
                tracing::error!("reminder loop iteration failed: {e}");
            }
        }
    });
}

/// Convert a natural-language time to a naive UTC datetime, or `None` if it
/// couldn't be parsed. Mirrors `_convert_time` (parsedatetime + pytz.localize).
fn convert_time(text: &str, now_utc: chrono::DateTime<Utc>) -> Option<NaiveDateTime> {
    let now_local = now_utc.with_timezone(&USER_TIMEZONE).naive_local();
    let local = timeparse::parse(text, now_local)?;
    Some(localize(local).naive_utc())
}

/// pytz's `localize(dt)` with its default `is_dst=False`: ambiguous times
/// (the repeated hour in November) resolve to standard time, and times that
/// don't exist (the skipped hour in March) are read with the standard offset.
fn localize(local: NaiveDateTime) -> chrono::DateTime<Utc> {
    match USER_TIMEZONE.from_local_datetime(&local) {
        LocalResult::Single(t) => t.with_timezone(&Utc),
        LocalResult::Ambiguous(a, b) => {
            // Standard time is the larger UTC offset distance from DST, i.e. the later instant.
            a.max(b).with_timezone(&Utc)
        }
        LocalResult::None => {
            let standard_offset = chrono::Duration::hours(6);
            Utc.from_utc_datetime(&(local + standard_offset))
        }
    }
}

/// Python's str() of a datetime: microseconds only when non-zero.
fn py_datetime(naive: NaiveDateTime, offset: Option<chrono::FixedOffset>) -> String {
    let mut s = if naive.nanosecond() / 1000 != 0 {
        naive.format("%Y-%m-%d %H:%M:%S%.6f").to_string()
    } else {
        naive.format("%Y-%m-%d %H:%M:%S").to_string()
    };
    if let Some(off) = offset {
        s.push_str(&off.to_string());
    }
    s
}

/// Test date parsing.
#[poise::command(prefix_command, aliases("tdp"), hide_in_help)]
async fn testdateparse(ctx: Context<'_>, #[rest] time: String) -> Result<(), Error> {
    let now = Utc::now();
    let parsed = convert_time(time.trim(), now)
        .map(|t| py_datetime(t, None))
        .unwrap_or_else(|| "None".into());
    let central = now.with_timezone(&USER_TIMEZONE);
    let utc_str = py_datetime(
        now.naive_utc(),
        Some(chrono::FixedOffset::east_opt(0).unwrap()),
    );
    let central_str = py_datetime(central.naive_local(), Some(central.offset().fix()));
    ctx.say(format!(
        "parsed time: {parsed}   utc now: {utc_str}    central now: {central_str}"
    ))
    .await?;
    Ok(())
}

/// Command alias for remindme and remindus
#[poise::command(prefix_command, hide_in_help)]
async fn remind(ctx: Context<'_>, target: String, #[rest] message: String) -> Result<(), Error> {
    match target.as_str() {
        "me" => remind_command_impl(ctx, message.trim(), true).await,
        "us" => remind_command_impl(ctx, message.trim(), false).await,
        _ => Ok(()),
    }
}

/// Remind me to do something in the future. It will DM the user who issued the command.
///
/// Usage: !remindme <when> to <what>
/// Special: Add "in this chat" or "in this channel" to post the reminder in the channel and mention you.
///
/// Example: !remindme in 1 hour to check the oven
/// Example: !remindme in 1 hour to check the oven in this chat
#[poise::command(prefix_command)]
async fn remindme(ctx: Context<'_>, #[rest] message: String) -> Result<(), Error> {
    remind_command_impl(ctx, message.trim(), true).await
}

/// Remind us to do something in the future. It will post in the channel where the command was issued.
///
/// Usage: !remindus <when> to <what>
///
/// Example: !remindus in 1 hour to check the oven
#[poise::command(prefix_command)]
async fn remindus(ctx: Context<'_>, #[rest] message: String) -> Result<(), Error> {
    remind_command_impl(ctx, message.trim(), false).await
}

/// What to store for a reminder command, or the reply explaining why not.
#[derive(Debug, PartialEq)]
enum Parsed {
    Reminder {
        remind_time: NaiveDateTime,
        content: String,
        reminder_type: ReminderType,
    },
    Reply(String),
}

/// The pure part of `_remind_command_impl`.
fn parse_reminder(message: &str, is_private: bool, now: chrono::DateTime<Utc>) -> Parsed {
    let mut reminder_type = if is_private {
        ReminderType::Private
    } else {
        ReminderType::Public
    };

    // "in this chat" / "in this channel": detected case-insensitively but, as in
    // Python, only removed where it appears in exactly this lowercase form.
    let mut message = message.to_string();
    for phrase in ["in this chat", "in this channel"] {
        if message.to_lowercase().contains(phrase) {
            message = message.replace(phrase, "").trim().to_string();
            if is_private {
                reminder_type = ReminderType::Mention;
            }
            break;
        }
    }

    let Some((time_phrase, content)) = message.split_once(" to ") else {
        return Parsed::Reply(
            "I couldn't understand. This command expects \" to \" to exactly separate the time and message, like \"!remind me tomorrow to check the mail\" :smile:".into(),
        );
    };

    match convert_time(time_phrase, now) {
        Some(remind_time) => Parsed::Reminder {
            remind_time,
            content: content.to_string(),
            reminder_type,
        },
        None => Parsed::Reply(format!(
            "I couldn't understand the time you entered: {time_phrase}"
        )),
    }
}

async fn remind_command_impl(
    ctx: Context<'_>,
    message: &str,
    is_private: bool,
) -> Result<(), Error> {
    match parse_reminder(message, is_private, Utc::now()) {
        Parsed::Reply(text) => {
            ctx.say(text).await?;
        }
        Parsed::Reminder {
            remind_time,
            content,
            reminder_type,
        } => {
            // Python dereferenced ctx.guild.id here, so DMs failed with an error.
            let guild_id = ctx.guild_id().ok_or("remindme used outside a guild")?;
            db::add_reminder(
                &ctx.data().pool,
                ctx.author().id.get() as i64,
                guild_id.get() as i64,
                ctx.channel_id().get() as i64,
                remind_time,
                &content,
                reminder_type,
            )
            .await?;
            if let Context::Prefix(prefix) = ctx {
                prefix.msg.react(ctx.http(), '✅').await?;
            }
        }
    }
    Ok(())
}

async fn check_reminders(http: &serenity::Http, pool: &PgPool) -> Result<(), Error> {
    for reminder in db::get_active_reminders(pool, 5).await? {
        tracing::info!("Trying to send reminder id: {}", reminder.id);
        match send_reminder(http, &reminder).await {
            Ok(()) => {
                if let Err(e) = db::mark_reminder_sent(pool, reminder.id).await {
                    tracing::error!("Error marking reminder {} as sent: {e}", reminder.id);
                }
            }
            // Retrying can't help, and would use up a slot in every batch.
            Err(e) if is_permanent(&e) => {
                tracing::error!("Giving up on reminder {}: {e}", reminder.id);
                if let Err(e) = db::abandon_reminder(pool, reminder.id).await {
                    tracing::error!("Error abandoning reminder {}: {e}", reminder.id);
                }
            }
            // Left unsent, so the next tick tries again.
            Err(e) => tracing::error!("Error sending reminder {}: {e}", reminder.id),
        }
    }
    Ok(())
}

#[derive(Debug)]
enum SendError {
    /// The row can't be turned into a message.
    BadRow(&'static str),
    Discord(serenity::Error),
}

impl std::fmt::Display for SendError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BadRow(reason) => f.write_str(reason),
            Self::Discord(e) => e.fmt(f),
        }
    }
}

impl From<serenity::Error> for SendError {
    fn from(e: serenity::Error) -> Self {
        Self::Discord(e)
    }
}

async fn send_reminder(http: &serenity::Http, reminder: &db::Reminder) -> Result<(), SendError> {
    let kind = ReminderType::from_db(&reminder.reminder_type)
        .ok_or(SendError::BadRow("unknown reminder type"))?;
    let content = &reminder.content;
    let text = match kind {
        ReminderType::Private => format!("You told me to remind you: {content}"),
        ReminderType::Public => format!("You told me to remind everyone: {content}"),
        ReminderType::Mention => format!(
            "<@{}> You told me to remind you: {content}",
            reminder.user_id
        ),
    };
    let message = serenity::CreateMessage::new().content(text);
    match kind {
        ReminderType::Private => {
            serenity::UserId::new(reminder.user_id as u64)
                .direct_message(http, message)
                .await?;
        }
        ReminderType::Public | ReminderType::Mention => {
            let channel_id = reminder
                .channel_id
                .ok_or(SendError::BadRow("no channel to post in"))?;
            serenity::ChannelId::new(channel_id as u64)
                .send_message(http, message)
                .await?;
        }
    }
    Ok(())
}

/// Will sending the same reminder again fail the same way?
fn is_permanent(error: &SendError) -> bool {
    match error {
        SendError::BadRow(_) => true,
        // serenity refused to send it, e.g. the text is over Discord's limit.
        SendError::Discord(serenity::Error::Model(_)) => true,
        SendError::Discord(serenity::Error::Http(serenity::HttpError::UnsuccessfulRequest(r))) => {
            is_permanent_status(r.status_code)
        }
        SendError::Discord(_) => false,
    }
}

/// Discord understood the request and said no: DMs closed or no access (403),
/// the user or channel is gone (404), or the message is invalid (400). Rate
/// limits, outages and a bad bot token (401) aren't the reminder's fault.
fn is_permanent_status(status: serenity::StatusCode) -> bool {
    matches!(
        status,
        serenity::StatusCode::BAD_REQUEST
            | serenity::StatusCode::FORBIDDEN
            | serenity::StatusCode::NOT_FOUND
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    fn utc(y: i32, mo: u32, d: u32, h: u32, mi: u32, s: u32) -> chrono::DateTime<Utc> {
        Utc.from_utc_datetime(
            &NaiveDate::from_ymd_opt(y, mo, d)
                .unwrap()
                .and_hms_opt(h, mi, s)
                .unwrap(),
        )
    }

    fn naive(y: i32, mo: u32, d: u32, h: u32, mi: u32, s: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(y, mo, d)
            .unwrap()
            .and_hms_opt(h, mi, s)
            .unwrap()
    }

    #[test]
    fn converts_central_wall_clock_to_utc() {
        // 2026-11-25 14:30:15 CST (UTC-6) == 20:30:15 UTC.
        let now = utc(2026, 11, 25, 20, 30, 15);
        assert_eq!(
            convert_time("in 1 hour", now),
            Some(naive(2026, 11, 25, 21, 30, 15))
        );
        // "tomorrow" is 09:00 Central == 15:00 UTC.
        assert_eq!(
            convert_time("tomorrow", now),
            Some(naive(2026, 11, 26, 15, 0, 0))
        );
        // Summer: CDT is UTC-5.
        let summer = utc(2026, 7, 1, 17, 0, 0);
        assert_eq!(
            convert_time("5pm", summer),
            Some(naive(2026, 7, 1, 22, 0, 0))
        );
        assert_eq!(convert_time("nonsense", now), None);
    }

    #[test]
    fn localize_matches_pytz_is_dst_false() {
        // 2026-11-01 01:30 happens twice in Central; pytz picks CST (UTC-6).
        assert_eq!(
            localize(naive(2026, 11, 1, 1, 30, 0)).naive_utc(),
            naive(2026, 11, 1, 7, 30, 0)
        );
        // 2026-03-08 02:30 doesn't exist; pytz reads it with the standard offset.
        assert_eq!(
            localize(naive(2026, 3, 8, 2, 30, 0)).naive_utc(),
            naive(2026, 3, 8, 8, 30, 0)
        );
    }

    #[test]
    fn parses_reminder_messages() {
        let now = utc(2026, 11, 25, 20, 30, 15);
        assert_eq!(
            parse_reminder("in 1 hour to check the oven", true, now),
            Parsed::Reminder {
                remind_time: naive(2026, 11, 25, 21, 30, 15),
                content: "check the oven".into(),
                reminder_type: ReminderType::Private,
            }
        );
        assert_eq!(
            parse_reminder("in 1 hour to check the oven in this chat", true, now),
            Parsed::Reminder {
                remind_time: naive(2026, 11, 25, 21, 30, 15),
                content: "check the oven".into(),
                reminder_type: ReminderType::Mention,
            }
        );
        // remindus ignores "in this chat" for the type but still strips it.
        assert_eq!(
            parse_reminder("in 1 hour to go in this channel", false, now),
            Parsed::Reminder {
                remind_time: naive(2026, 11, 25, 21, 30, 15),
                content: "go".into(),
                reminder_type: ReminderType::Public,
            }
        );
        // Only " to " splits, and only once.
        assert_eq!(
            parse_reminder("tomorrow to go to the store", false, now),
            Parsed::Reminder {
                remind_time: naive(2026, 11, 26, 15, 0, 0),
                content: "go to the store".into(),
                reminder_type: ReminderType::Public,
            }
        );
        assert!(
            matches!(parse_reminder("tomorrow check mail", true, now), Parsed::Reply(r) if r.starts_with("I couldn't understand. This command expects"))
        );
        assert_eq!(
            parse_reminder("whenever to do it", true, now),
            Parsed::Reply("I couldn't understand the time you entered: whenever".into())
        );
    }

    #[test]
    fn mixed_case_phrase_sets_type_but_is_not_removed() {
        let now = utc(2026, 11, 25, 20, 30, 15);
        assert_eq!(
            parse_reminder("in 1 hour to eat In This Chat", true, now),
            Parsed::Reminder {
                remind_time: naive(2026, 11, 25, 21, 30, 15),
                content: "eat In This Chat".into(),
                reminder_type: ReminderType::Mention,
            }
        );
    }

    #[test]
    fn python_datetime_formatting() {
        assert_eq!(
            py_datetime(naive(2026, 1, 2, 3, 4, 5), None),
            "2026-01-02 03:04:05"
        );
        let with_micros = naive(2026, 1, 2, 3, 4, 5).with_nanosecond(120_000).unwrap();
        assert_eq!(
            py_datetime(
                with_micros,
                Some(chrono::FixedOffset::west_opt(6 * 3600).unwrap())
            ),
            "2026-01-02 03:04:05.000120-06:00"
        );
    }

    #[test]
    fn only_refusals_are_permanent() {
        for status in [400, 403, 404] {
            let status = serenity::StatusCode::from_u16(status).unwrap();
            assert!(is_permanent_status(status), "{status}");
        }
        for status in [401, 429, 500, 502, 503] {
            let status = serenity::StatusCode::from_u16(status).unwrap();
            assert!(!is_permanent_status(status), "{status}");
        }
        assert!(is_permanent(&SendError::BadRow("no channel to post in")));
        assert!(is_permanent(&SendError::Discord(serenity::Error::Model(
            serenity::ModelError::MessageTooLong(1)
        ))));
        assert!(!is_permanent(&SendError::Discord(serenity::Error::Other(
            "connection reset"
        ))));
    }
}
