//! To remind us to do good things on Saturday. Port of cogs/saturday.
//!
//! Every day at 07:00 UTC-6 (a fixed offset, like the Python bot, so it is
//! 08:00 local during daylight saving time), if today is Saturday, DM the
//! owner the Saturday image.

use std::time::Duration;

use chrono::{DateTime, Datelike, Days, FixedOffset, NaiveTime, TimeZone, Utc, Weekday};
use poise::serenity_prelude as serenity;

use crate::bot::{Command, Data, Error};

pub fn commands() -> Vec<Command> {
    vec![]
}

pub async fn on_event(
    _ctx: &serenity::Context,
    _event: &serenity::FullEvent,
    _data: &Data,
) -> Result<(), Error> {
    Ok(())
}

pub async fn start(ctx: &serenity::Context, data: &Data) {
    let ctx = ctx.clone();
    let owner = serenity::UserId::new(data.config.owner_id);
    tracing::info!("Starting {} update loop", module_path!());
    tokio::spawn(async move {
        loop {
            let now = Utc::now();
            let wait = (next_run_after(now) - now)
                .to_std()
                .unwrap_or(Duration::ZERO);
            tokio::time::sleep(wait).await;
            // `datetime.date.today()`: the server's local date.
            if chrono::Local::now().weekday() == Weekday::Sat
                && let Err(e) = send_saturday(&ctx, owner).await
            {
                tracing::warn!("saturday: failed to DM owner: {e}");
            }
            // Don't fire twice within the same second.
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    });
}

const IMAGE: &[u8] = include_bytes!("saturday.jpg");
const IMAGE_NAME: &str = "Saturday.jpg";

async fn send_saturday(ctx: &serenity::Context, owner: serenity::UserId) -> Result<(), Error> {
    let message = serenity::CreateMessage::new()
        .add_file(serenity::CreateAttachment::bytes(IMAGE, IMAGE_NAME));
    owner.direct_message(ctx, message).await?;
    Ok(())
}

/// 07:00 at UTC-6, the `SEVEN_AM_CENTRAL` of the Python loop.
fn run_offset() -> FixedOffset {
    FixedOffset::west_opt(6 * 3600).expect("valid offset")
}

/// The first 07:00 UTC-6 strictly after `now`.
fn next_run_after(now: DateTime<Utc>) -> DateTime<Utc> {
    let tz = run_offset();
    let local = now.with_timezone(&tz);
    let seven = NaiveTime::from_hms_opt(7, 0, 0).expect("valid time");
    let today = tz
        .from_local_datetime(&local.date_naive().and_time(seven))
        .single()
        .expect("fixed offsets are unambiguous");
    let next = if today > local {
        today
    } else {
        today + Days::new(1)
    };
    next.with_timezone(&Utc)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
    }

    #[test]
    fn next_run_is_13_utc() {
        assert_eq!(
            next_run_after(utc("2026-11-28T12:59:59Z")),
            utc("2026-11-28T13:00:00Z")
        );
        assert_eq!(
            next_run_after(utc("2026-11-28T13:00:00Z")),
            utc("2026-11-29T13:00:00Z")
        );
        assert_eq!(
            next_run_after(utc("2026-11-28T23:30:00Z")),
            utc("2026-11-29T13:00:00Z")
        );
        // Just after midnight UTC is still the previous day at UTC-6.
        assert_eq!(
            next_run_after(utc("2026-11-29T02:00:00Z")),
            utc("2026-11-29T13:00:00Z")
        );
    }

    #[test]
    fn image_is_embedded() {
        assert!(IMAGE.starts_with(&[0xFF, 0xD8])); // JPEG magic
    }
}
