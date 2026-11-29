//! Tunables and time/format helpers (port of constants.py).

use chrono::{Datelike, Duration, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc};
use chrono_tz::Tz;

/// Timezone used to interpret candidate days and displayed hour labels.
/// Absolute moments (deadline, locked-in time) render in each viewer's local
/// time via Discord timestamps.
pub const DRAFT_TIMEZONE: Tz = chrono_tz::US::Central;
pub const TIMEZONE_LABEL: &str = "US Central"; // keep in sync with DRAFT_TIMEZONE

/// A draft doesn't fire with fewer than this many players.
pub const MIN_PLAYERS: usize = 6;

pub const DEFAULT_DEADLINE_HOURS: i64 = 72;
pub const DEFAULT_HOUR_START: i32 = 12; // noon
pub const DEFAULT_HOUR_END: i32 = 22; // 10 PM (last selectable *start* time)
pub const MAX_CANDIDATE_DAYS: usize = 4; // 5 component rows: 4 selects + 1 button row

// Reminder cadence
pub const FIRST_DM_HOURS: i64 = 24;
pub const SECOND_DM_HOURS: i64 = 48;
pub const LAST_CALL_HOURS_BEFORE_DEADLINE: i64 = 12;
pub const DAY_OF_REMINDER_HOURS_BEFORE: i64 = 2;

pub const DRAFT_LENGTH_HOURS: i64 = 4; // scheduled event end time

pub const DEFAULT_SESSION_NAME: &str = "Draft";

pub const POLLING_INTERVAL_MINUTES: u64 = 5;
pub const ACTIVE_STATUSES: &[&str] = &["collecting", "needs_organizer", "decided"];

/// Weekday aliases -> Monday=0 .. Sunday=6 (Python `date.weekday()`).
pub fn weekday_alias(token: &str) -> Option<u32> {
    Some(match token {
        "mon" | "monday" => 0,
        "tue" | "tues" | "tuesday" => 1,
        "wed" | "weds" | "wednesday" => 2,
        "thu" | "thur" | "thurs" | "thursday" => 3,
        "fri" | "friday" => 4,
        "sat" | "saturday" => 5,
        "sun" | "sunday" => 6,
        _ => return None,
    })
}

/// 18 -> "6 PM", 0 -> "12 AM", 12 -> "12 PM"
pub fn fmt_hour(hour: i32) -> String {
    let suffix = if hour < 12 { "AM" } else { "PM" };
    let display = match hour.rem_euclid(12) {
        0 => 12,
        h => h,
    };
    format!("{display} {suffix}")
}

/// 2026-07-17 -> "Fri Jul 17"
pub fn fmt_day(d: NaiveDate) -> String {
    format!("{} {}", d.format("%a %b"), d.day())
}

/// Stored start hours -> the coarse label the user picked.
/// [12..=22] -> "anytime", [15..=22] -> "after 3 PM", [] -> "can't"
pub fn describe_hours(hours: &[i32], hour_start: i32, hour_end: i32) -> String {
    if hours.is_empty() {
        return "can't".into();
    }
    let mut hs = hours.to_vec();
    hs.sort_unstable();
    if hs == (hs[0]..=hour_end).collect::<Vec<_>>() {
        return if hs[0] <= hour_start {
            "anytime".into()
        } else {
            format!("after {}", fmt_hour(hs[0]))
        };
    }
    hs.iter()
        .map(|h| fmt_hour(*h))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Local (day, start hour) -> naive UTC datetime, for storage.
///
/// Matches pytz `localize()` (is_dst=False): an ambiguous fall-back time
/// resolves to standard time, and a spring-forward gap time is read with the
/// standard (pre-transition) offset.
pub fn local_slot_to_utc(day: NaiveDate, hour: i32) -> NaiveDateTime {
    let naive = day.and_time(NaiveTime::from_hms_opt(hour as u32, 0, 0).expect("hour 0..=23"));
    match DRAFT_TIMEZONE.from_local_datetime(&naive) {
        chrono::LocalResult::Single(dt) => dt.naive_utc(),
        chrono::LocalResult::Ambiguous(_, standard) => standard.naive_utc(),
        chrono::LocalResult::None => {
            let before = DRAFT_TIMEZONE
                .from_local_datetime(&(naive - Duration::hours(1)))
                .earliest()
                .expect("an hour before a DST gap is valid");
            before.naive_utc() + Duration::hours(1)
        }
    }
}

/// Naive UTC datetime -> local datetime.
pub fn utc_to_local(dt_naive_utc: NaiveDateTime) -> chrono::DateTime<Tz> {
    Utc.from_utc_datetime(&dt_naive_utc)
        .with_timezone(&DRAFT_TIMEZONE)
}

/// `<t:EPOCH:STYLE>`
pub fn discord_timestamp(dt_naive_utc: NaiveDateTime, style: char) -> String {
    format!("<t:{}:{}>", dt_naive_utc.and_utc().timestamp(), style)
}

/// Current UTC time as a naive datetime (Python `datetime.utcnow()`).
pub fn utcnow() -> NaiveDateTime {
    Utc::now().naive_utc()
}

/// Today's date in the draft timezone.
pub fn local_today() -> NaiveDate {
    Utc::now().with_timezone(&DRAFT_TIMEZONE).date_naive()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    #[test]
    fn formats_hours() {
        assert_eq!(fmt_hour(0), "12 AM");
        assert_eq!(fmt_hour(11), "11 AM");
        assert_eq!(fmt_hour(12), "12 PM");
        assert_eq!(fmt_hour(18), "6 PM");
        assert_eq!(fmt_hour(23), "11 PM");
    }

    #[test]
    fn formats_days() {
        assert_eq!(fmt_day(d(2026, 7, 17)), "Fri Jul 17");
        assert_eq!(fmt_day(d(2026, 7, 5)), "Sun Jul 5");
    }

    #[test]
    fn describes_hours() {
        let all: Vec<i32> = (12..=22).collect();
        assert_eq!(describe_hours(&all, 12, 22), "anytime");
        assert_eq!(
            describe_hours(&(15..=22).collect::<Vec<_>>(), 12, 22),
            "after 3 PM"
        );
        assert_eq!(describe_hours(&[], 12, 22), "can't");
        assert_eq!(describe_hours(&[20, 18], 12, 22), "6 PM, 8 PM");
        // starts before hour_start but runs to the end -> still anytime
        assert_eq!(
            describe_hours(&(10..=22).collect::<Vec<_>>(), 12, 22),
            "anytime"
        );
    }

    #[test]
    fn converts_local_slots() {
        // CDT (UTC-5) in July
        assert_eq!(
            local_slot_to_utc(d(2026, 7, 17), 20),
            d(2026, 7, 18).and_hms_opt(1, 0, 0).unwrap()
        );
        // CST (UTC-6) in January
        assert_eq!(
            local_slot_to_utc(d(2026, 1, 9), 20),
            d(2026, 1, 10).and_hms_opt(2, 0, 0).unwrap()
        );
        // Fall back (2026-11-01 01:00 is ambiguous): pytz -> CST (07:00 UTC)
        assert_eq!(
            local_slot_to_utc(d(2026, 11, 1), 1),
            d(2026, 11, 1).and_hms_opt(7, 0, 0).unwrap()
        );
        // Spring forward gap (2026-03-08 02:00 doesn't exist): pytz -> 08:00 UTC
        assert_eq!(
            local_slot_to_utc(d(2026, 3, 8), 2),
            d(2026, 3, 8).and_hms_opt(8, 0, 0).unwrap()
        );
    }

    #[test]
    fn roundtrips_local() {
        let utc = local_slot_to_utc(d(2026, 7, 17), 20);
        let local = utc_to_local(utc);
        assert_eq!(local.date_naive(), d(2026, 7, 17));
        assert_eq!(chrono::Timelike::hour(&local), 20);
    }

    #[test]
    fn formats_timestamps() {
        let dt = d(2026, 7, 18).and_hms_opt(1, 0, 0).unwrap();
        assert_eq!(discord_timestamp(dt, 'F'), "<t:1784336400:F>");
        assert_eq!(discord_timestamp(dt, 'R'), "<t:1784336400:R>");
    }

    #[test]
    fn weekday_aliases() {
        assert_eq!(weekday_alias("thurs"), Some(3));
        assert_eq!(weekday_alias("sun"), Some(6));
        assert_eq!(weekday_alias("funday"), None);
    }
}
