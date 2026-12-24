//! Turns recorded activity into the numbers and words on a `/stats` card.

use std::collections::{BTreeMap, HashMap};

use chrono::{DateTime, Datelike, Days, DurationRound, NaiveDate, TimeDelta, Timelike, Utc};

use super::db::read::Stay;
use crate::features::remindme::USER_TIMEZONE;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Chat,
    Voice,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, poise::ChoiceParameter)]
pub enum Period {
    #[name = "Last 7 days"]
    Week,
    #[name = "Last 30 days"]
    Month,
    #[name = "Last 12 months"]
    Year,
    #[name = "All time"]
    AllTime,
}

impl Period {
    /// The first day it covers, counting today as one of its days.
    pub fn first_day(self, today: NaiveDate) -> Option<NaiveDate> {
        let days = match self {
            Period::Week => 7,
            Period::Month => 30,
            Period::Year => 365,
            Period::AllTime => return None,
        };
        Some(today - Days::new(days - 1))
    }

    pub fn label(self) -> &'static str {
        match self {
            Period::Week => "last 7 days",
            Period::Month => "last 30 days",
            Period::Year => "last 12 months",
            Period::AllTime => "all time",
        }
    }
}

/// Messages, or hours in voice, in the hour that starts at each time.
pub type Hours = Vec<(DateTime<Utc>, f64)>;

pub fn local_date(time: DateTime<Utc>) -> NaiveDate {
    time.with_timezone(&USER_TIMEZONE).date_naive()
}

/// When a day starts in the time zone that stats are shown in.
pub fn start_of(day: NaiveDate) -> DateTime<Utc> {
    day.and_hms_opt(0, 0, 0)
        .and_then(|midnight| midnight.and_local_timezone(USER_TIMEZONE).earliest())
        .expect("Central time never skips midnight")
        .to_utc()
}

/// Spread stays over the clock hours they cover.
pub fn voice_hours(stays: &[Stay]) -> Hours {
    let mut hours: BTreeMap<DateTime<Utc>, f64> = BTreeMap::new();
    for stay in stays {
        let mut from = stay.started_at;
        while from < stay.ended_at {
            let hour = from
                .duration_trunc(TimeDelta::hours(1))
                .expect("dates are far from the limits");
            let to = stay.ended_at.min(hour + TimeDelta::hours(1));
            *hours.entry(hour).or_default() += length(from, to);
            from = to;
        }
    }
    hours.into_iter().collect()
}

/// In hours.
fn length(from: DateTime<Utc>, to: DateTime<Utc>) -> f64 {
    (to - from).num_milliseconds() as f64 / 3_600_000.0
}

pub fn total(hours: &Hours) -> f64 {
    hours.iter().map(|(_, value)| value).sum()
}

pub fn by_day(hours: &Hours) -> BTreeMap<NaiveDate, f64> {
    let mut days = BTreeMap::new();
    for (hour, value) in hours {
        *days.entry(local_date(*hour)).or_default() += value;
    }
    days
}

/// `grid[days from Monday][hour]`
pub fn by_weekday(hours: &Hours) -> [[f64; 24]; 7] {
    let mut grid = [[0.0; 24]; 7];
    for (hour, value) in hours {
        let local = hour.with_timezone(&USER_TIMEZONE);
        let weekday = local.weekday().num_days_from_monday() as usize;
        grid[weekday][local.hour() as usize] += value;
    }
    grid
}

/// Hours in voice per channel or per member, highest first.
pub fn voice_by(stays: &[Stay], key: impl Fn(&Stay) -> i64) -> Vec<(i64, f64)> {
    let mut sums = HashMap::new();
    for stay in stays {
        *sums.entry(key(stay)).or_default() += length(stay.started_at, stay.ended_at);
    }
    highest_first(sums)
}

/// How long each other person was in the same channel at the same time, longest first.
/// `mine` are one member's stays, which never overlap each other.
pub fn time_together(mine: &[Stay], everyone: &[Stay]) -> Vec<(i64, f64)> {
    let mut by_channel: HashMap<i64, Vec<&Stay>> = HashMap::new();
    for stay in mine {
        by_channel.entry(stay.channel_id).or_default().push(stay);
    }
    for stays in by_channel.values_mut() {
        stays.sort_by_key(|s| s.started_at);
    }
    let mut sums = HashMap::new();
    for other in everyone {
        let Some(stays) = by_channel.get(&other.channel_id) else {
            continue;
        };
        if stays[0].user_id == other.user_id {
            continue;
        }
        let first = stays.partition_point(|s| s.ended_at <= other.started_at);
        for stay in stays[first..]
            .iter()
            .take_while(|s| s.started_at < other.ended_at)
        {
            let from = stay.started_at.max(other.started_at);
            let to = stay.ended_at.min(other.ended_at);
            *sums.entry(other.user_id).or_default() += length(from, to);
        }
    }
    highest_first(sums)
}

fn highest_first(sums: HashMap<i64, f64>) -> Vec<(i64, f64)> {
    let mut sums: Vec<(i64, f64)> = sums.into_iter().collect();
    sums.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    sums
}

/// "Best streak 5 days, best day Apr 20 (66)"
pub fn best_days(kind: Kind, days: &BTreeMap<NaiveDate, f64>) -> String {
    let (mut streak, mut run, mut previous) = (0, 0, None);
    let mut best: Option<(NaiveDate, f64)> = None;
    for (day, value) in days.iter().filter(|(_, value)| **value > 0.0) {
        run = if previous == day.pred_opt() {
            run + 1
        } else {
            1
        };
        previous = Some(*day);
        streak = streak.max(run);
        if best.is_none_or(|(_, highest)| *value > highest) {
            best = Some((*day, *value));
        }
    }
    let Some((day, value)) = best else {
        return String::new();
    };
    format!(
        "Best streak {}, best day {} ({})",
        count(streak, "day"),
        day.format("%b %-d"),
        amount(kind, value)
    )
}

/// "Busiest on Fridays at 9 pm"
pub fn busiest_hour(grid: &[[f64; 24]; 7]) -> String {
    const DAYS: [&str; 7] = [
        "Mondays",
        "Tuesdays",
        "Wednesdays",
        "Thursdays",
        "Fridays",
        "Saturdays",
        "Sundays",
    ];
    let (mut best, mut at) = (0.0, (0, 0));
    for (day, hours) in grid.iter().enumerate() {
        for (hour, value) in hours.iter().enumerate() {
            if *value > best {
                (best, at) = (*value, (day, hour));
            }
        }
    }
    let hour = match at.1 {
        0 => "midnight".to_string(),
        12 => "noon".to_string(),
        hour @ 1..12 => format!("{hour} am"),
        hour => format!("{} pm", hour - 12),
    };
    format!("Busiest on {} at {hour}", DAYS[at.0])
}

/// Short, for next to a bar: "1,234", "45 min", "3.4 h".
pub fn amount(kind: Kind, value: f64) -> String {
    match kind {
        Kind::Chat => thousands(value),
        Kind::Voice if in_minutes(value) => format!("{:.0} min", (value * 60.0).max(1.0)),
        Kind::Voice => format!("{} h", hours_number(value)),
    }
}

/// "1,234 messages" or "3.4 hours in voice"
pub fn headline(kind: Kind, value: f64) -> String {
    match kind {
        Kind::Chat => count(value as u64, "message"),
        Kind::Voice if in_minutes(value) => {
            let minutes = (value * 60.0).round().max(1.0) as u64;
            format!("{} in voice", count(minutes, "minute"))
        }
        Kind::Voice => {
            let number = hours_number(value);
            let s = if number == "1" { "" } else { "s" };
            format!("{number} hour{s} in voice")
        }
    }
}

/// "61 messages a week", or `None` over less than two weeks or if it rounds to nothing.
pub fn weekly(kind: Kind, total: f64, first: DateTime<Utc>, now: DateTime<Utc>) -> Option<String> {
    let weeks = length(first, now) / (24.0 * 7.0);
    let rate = (total / weeks).round();
    if weeks < 2.0 || rate < 1.0 {
        return None;
    }
    let unit = match kind {
        Kind::Chat => "message",
        Kind::Voice => "hour",
    };
    Some(format!("{} a week", count(rate as u64, unit)))
}

/// Whether to say "59 min" instead of "1 h".
fn in_minutes(hours: f64) -> bool {
    (hours * 60.0).round() < 60.0
}

fn hours_number(value: f64) -> String {
    let tenths = (value * 10.0).round() / 10.0;
    if tenths >= 10.0 || tenths.fract() == 0.0 {
        thousands(value)
    } else {
        format!("{tenths:.1}")
    }
}

fn count(n: u64, unit: &str) -> String {
    let s = if n == 1 { "" } else { "s" };
    format!("{} {unit}{s}", thousands(n as f64))
}

fn thousands(value: f64) -> String {
    let digits = format!("{value:.0}");
    let mut out = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc(s: &str) -> DateTime<Utc> {
        format!("2026-{s}:00Z").parse().unwrap()
    }

    fn day(s: &str) -> NaiveDate {
        format!("2026-{s}").parse().unwrap()
    }

    fn stay(user_id: i64, channel_id: i64, from: &str, to: &str) -> Stay {
        Stay {
            user_id,
            channel_id,
            started_at: utc(from),
            ended_at: utc(to),
        }
    }

    #[test]
    fn a_period_includes_today() {
        let today = day("12-24");
        assert_eq!(Period::Week.first_day(today), Some(day("12-18")));
        assert_eq!(
            Period::Year.first_day(today),
            Some(super::super::cards::first_day_of_year(today)),
            "so that the year card's total matches its squares"
        );
        assert_eq!(Period::AllTime.first_day(today), None);
    }

    #[test]
    fn days_are_central() {
        // 05:59 UTC is still the day before in winter, and 05:00 is midnight in summer.
        assert_eq!(local_date(utc("12-24T05:59")), day("12-23"));
        assert_eq!(start_of(day("12-24")), utc("12-24T06:00"));
        assert_eq!(start_of(day("07-01")), utc("07-01T05:00"));
        let grid = by_weekday(&vec![(utc("12-25T03:00"), 2.0)]);
        assert_eq!(grid[3][21], 2.0, "Thursday 9 pm");
        assert_eq!(busiest_hour(&grid), "Busiest on Thursdays at 9 pm");
    }

    #[test]
    fn splits_a_stay_at_every_hour() {
        let stays = [stay(1, 1, "12-24T05:30", "12-24T07:15")];
        let hours = voice_hours(&stays);
        assert_eq!(
            hours,
            [
                (utc("12-24T05:00"), 0.5),
                (utc("12-24T06:00"), 1.0),
                (utc("12-24T07:00"), 0.25)
            ]
        );
        let days = by_day(&hours);
        assert_eq!(days[&day("12-23")], 0.5);
        assert_eq!(days[&day("12-24")], 1.25);
        assert_eq!(voice_by(&stays, |s| s.channel_id), [(1, 1.75)]);
    }

    #[test]
    fn together_needs_the_same_channel_at_the_same_time() {
        let mine = [
            stay(1, 7, "12-24T01:00", "12-24T02:00"),
            stay(1, 7, "12-24T03:00", "12-24T04:00"),
            stay(1, 8, "12-24T05:00", "12-24T06:00"),
        ];
        let everyone = [
            mine[0].clone(),
            // There the whole time, but only counted while I was.
            stay(2, 7, "12-24T00:00", "12-24T09:00"),
            stay(3, 7, "12-24T01:45", "12-24T03:15"),
            stay(4, 9, "12-24T01:00", "12-24T02:00"),
            stay(5, 7, "12-24T02:00", "12-24T03:00"),
        ];
        assert_eq!(time_together(&mine, &everyone), [(2, 2.0), (3, 0.5)]);
        assert_eq!(time_together(&[], &everyone), []);
    }

    #[test]
    fn best_streak_and_day() {
        let days = [
            ("12-01", 3.0),
            ("12-02", 9.0),
            ("12-04", 9.0),
            ("12-05", 0.0),
        ];
        let days = days.into_iter().map(|(d, v)| (day(d), v)).collect();
        assert_eq!(
            best_days(Kind::Chat, &days),
            "Best streak 2 days, best day Dec 2 (9)"
        );
        assert_eq!(best_days(Kind::Chat, &BTreeMap::new()), "");
    }

    #[test]
    fn words_for_amounts() {
        let voice = |v| (amount(Kind::Voice, v), headline(Kind::Voice, v));
        let expect = |a: &str, b: &str| (a.to_string(), b.to_string());
        assert_eq!(voice(0.001), expect("1 min", "1 minute in voice"));
        assert_eq!(voice(0.75), expect("45 min", "45 minutes in voice"));
        assert_eq!(voice(0.9999), expect("1 h", "1 hour in voice"));
        assert_eq!(voice(3.44), expect("3.4 h", "3.4 hours in voice"));
        assert_eq!(voice(9.97), expect("10 h", "10 hours in voice"));
        assert_eq!(voice(1516.7), expect("1,517 h", "1,517 hours in voice"));
        assert_eq!(headline(Kind::Chat, 1.0), "1 message");
        assert_eq!(headline(Kind::Chat, 1234567.0), "1,234,567 messages");
    }

    #[test]
    fn weekly_rate_needs_some_weeks() {
        let now = utc("12-24T00:00");
        let rate = |first, total| weekly(Kind::Chat, total, utc(first), now);
        assert_eq!(rate("12-03T00:00", 30.0).unwrap(), "10 messages a week");
        assert_eq!(rate("12-03T00:00", 1.0), None);
        assert_eq!(rate("12-20T00:00", 30.0), None);
    }
}
