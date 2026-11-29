//! Natural-language time parsing for reminders.
//!
//! The Python bot used `parsedatetime.Calendar().parseDT()`. This is a port of
//! the subset of its English grammar that reminders realistically use, keeping
//! parsedatetime's quirks: date-only phrases like "tomorrow" default to 09:00,
//! a bare weekday keeps the current time of day, past times are not rolled
//! forward, "this <weekday>" means this Monday-based week, and so on.
//! `fixture.rs` holds parsedatetime 2.6's real outputs for ~150 phrases, and
//! the tests below require an exact match for every one of them.
//!
//! As in parsedatetime, recognised phrases are picked out of the text and
//! other words are ignored ("please in 1 hour" works). If nothing at all is
//! recognised, the parse fails.

use std::sync::LazyLock;

use chrono::{Datelike, Duration, Months, NaiveDate, NaiveDateTime, NaiveTime, Timelike, Weekday};
use regex::Regex;

const WEEKDAYS: [(&str, Weekday); 7] = [
    ("monday|mon", Weekday::Mon),
    ("tuesday|tues|tue", Weekday::Tue),
    ("wednesday|wed", Weekday::Wed),
    ("thursday|thu", Weekday::Thu),
    ("friday|fri", Weekday::Fri),
    ("saturday|sat", Weekday::Sat),
    ("sunday|sun", Weekday::Sun),
];

const MONTHS: [&str; 12] = [
    "january|jan",
    "february|feb",
    "march|mar",
    "april|apr",
    "may",
    "june|jun",
    "july|jul",
    "august|aug",
    "september|sep",
    "october|oct",
    "november|nov",
    "december|dec",
];

/// parsedatetime's `numbers` table (note: no "twelve" and nothing above twenty).
const NUMBER_WORDS: [(&str, f64); 22] = [
    ("zero", 0.0),
    ("one", 1.0),
    ("a", 1.0),
    ("an", 1.0),
    ("two", 2.0),
    ("three", 3.0),
    ("four", 4.0),
    ("five", 5.0),
    ("six", 6.0),
    ("seven", 7.0),
    ("eight", 8.0),
    ("nine", 9.0),
    ("ten", 10.0),
    ("eleven", 11.0),
    ("thirteen", 13.0),
    ("fourteen", 14.0),
    ("fifteen", 15.0),
    ("sixteen", 16.0),
    ("seventeen", 17.0),
    ("eighteen", 18.0),
    ("nineteen", 19.0),
    ("twenty", 20.0),
];

/// Named times of day (parsedatetime's `re_sources`). Longest first so the
/// regex alternation prefers "end of day" over shorter overlaps.
const NAMED_TIMES: [(&str, u32); 12] = [
    ("end of day", 17),
    ("afternoon", 13),
    ("breakfast", 8),
    ("midnight", 0),
    ("tonight", 21),
    ("evening", 18),
    ("morning", 6),
    ("dinner", 19),
    ("lunch", 12),
    ("night", 21),
    ("noon", 12),
    ("eod", 17),
];

#[derive(Clone, Copy)]
enum Unit {
    Seconds,
    Minutes,
    Hours,
    Days,
    Weeks,
    Months,
    Years,
}

/// parsedatetime's `units` table. Plurals outside it ("hrs", "wks") are not units.
fn unit_for(word: &str) -> Option<Unit> {
    Some(match word {
        "second" | "seconds" | "sec" | "secs" | "s" => Unit::Seconds,
        "minute" | "minutes" | "min" | "mins" | "m" => Unit::Minutes,
        "hour" | "hours" | "hr" | "h" => Unit::Hours,
        "day" | "days" | "dy" | "d" => Unit::Days,
        "week" | "weeks" | "wk" | "w" => Unit::Weeks,
        "month" | "months" | "mth" => Unit::Months,
        "year" | "years" | "yr" | "y" => Unit::Years,
        _ => return None,
    })
}

fn alternation<'a>(items: impl Iterator<Item = &'a str>) -> String {
    items.collect::<Vec<_>>().join("|")
}

fn weekday_alt() -> String {
    alternation(WEEKDAYS.iter().map(|(n, _)| *n))
}

fn month_alt() -> String {
    alternation(MONTHS.iter().copied())
}

static RE_CLOCK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?:^|[^\w:])(\d{1,2}):(\d{2})(?::(\d{2}))?(?:\s*(a\.m\.|p\.m\.|am|pm|a|p))?(?:$|[^\w:])",
    )
    .unwrap()
});
static RE_MERIDIAN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:^|[^\w:.])(\d{1,2})(?:\s*(a\.m\.|p\.m\.|am|pm)|(a|p))(?:$|[^\w.])").unwrap()
});
static RE_NAMED_TIME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"\b({})\b",
        alternation(NAMED_TIMES.iter().map(|(n, _)| *n))
    ))
    .unwrap()
});
static RE_ISO_DATE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(\d{4})-(\d{1,2})-(\d{1,2})\b").unwrap());
static RE_SLASH_DATE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(\d{1,2})/(\d{1,2})(?:/(\d{4}|\d{2}))?\b").unwrap());
static RE_MONTH_DAY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"\b({})\.?\s+(\d{{1,2}})(?:st|nd|rd|th)?\b(?:,?\s+(\d{{4}})\b)?",
        month_alt()
    ))
    .unwrap()
});
static RE_DAY_MONTH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"\b(\d{{1,2}})(?:st|nd|rd|th)?\s+({})\b(?:,?\s+(\d{{4}})\b)?",
        month_alt()
    ))
    .unwrap()
});
static RE_DAY_OFFSET: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(today|tomorrow|yesterday)\b").unwrap());
static RE_MODIFIED_WEEKDAY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"\b(this|next|last)\s+({})\b", weekday_alt())).unwrap());
static RE_WEEKDAY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"\b({})\b", weekday_alt())).unwrap());
static RE_NEXT_PERIOD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(next|last)\s+(week|month|year)\b").unwrap());
static RE_NOW: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bnow\b").unwrap());
static RE_DURATION: LazyLock<Regex> = LazyLock::new(|| {
    let words = alternation(NUMBER_WORDS.iter().map(|(w, _)| *w));
    Regex::new(&format!(
        r"(?:^|[^\w.,-])(-?\d+(?:\.\d+)?|(?:{words})\b)\s*([a-z]+)\b"
    ))
    .unwrap()
});

enum DateSpec {
    /// A date chosen by a "start of day" phrase (tomorrow, next monday, next
    /// week, ...). parsedatetime puts these at 09:00.
    StartOfDay(NaiveDate),
    /// An explicit date or a bare weekday. Keeps the current time of day.
    KeepTime(NaiveDate),
}

fn weekday_of(name: &str) -> Weekday {
    WEEKDAYS
        .iter()
        .find(|(alts, _)| alts.split('|').any(|a| a == name))
        .map(|(_, d)| *d)
        .expect("regex only matches known weekdays")
}

fn month_of(name: &str) -> u32 {
    MONTHS
        .iter()
        .position(|alts| alts.split('|').any(|a| a == name))
        .expect("regex only matches known months") as u32
        + 1
}

/// Blank out a matched span so later passes don't see it again.
fn consume(text: &mut String, start: usize, end: usize) {
    text.replace_range(start..end, &" ".repeat(end - start));
}

/// Monday of the week containing `date`.
fn week_start(date: NaiveDate) -> NaiveDate {
    date - Duration::days(date.weekday().num_days_from_monday() as i64)
}

/// A date with no year: this year, or next year if it already passed.
fn upcoming(today: NaiveDate, month: u32, day: u32) -> Option<NaiveDate> {
    let this_year = NaiveDate::from_ymd_opt(today.year(), month, day)?;
    if this_year < today {
        NaiveDate::from_ymd_opt(today.year() + 1, month, day)
    } else {
        Some(this_year)
    }
}

fn expand_year(year: &str) -> i32 {
    let y: i32 = year.parse().unwrap_or(0);
    if year.len() == 2 { 2000 + y } else { y }
}

fn hour_with_meridian(hour: u32, meridian: Option<&str>) -> Option<u32> {
    match meridian.and_then(|m| m.chars().next()) {
        None => (hour <= 24).then_some(hour % 24),
        Some(m) => {
            if !(1..=12).contains(&hour) {
                return None;
            }
            let base = hour % 12;
            Some(if m == 'p' { base + 12 } else { base })
        }
    }
}

/// Parse `text` relative to `now`, a naive wall-clock time in the user's
/// timezone (parsedatetime's sourceTime). Returns `None` when nothing in the
/// text looks like a time.
pub fn parse(text: &str, now: NaiveDateTime) -> Option<NaiveDateTime> {
    let now = now.with_nanosecond(0)?;
    let today = now.date();
    let mut text = text.to_lowercase();
    let mut recognised = false;

    // Time of day. An explicit clock time beats a named one ("tonight at 10pm").
    let mut named_time: Option<NaiveTime> = None;
    let mut clock_time: Option<NaiveTime> = None;
    while let Some(c) = RE_CLOCK.captures(&text) {
        let (start, end) = (c.get(0).unwrap().start(), c.get(0).unwrap().end());
        let hour: u32 = c[1].parse().unwrap();
        let minute: u32 = c[2].parse().unwrap();
        let second: u32 = c.get(3).map_or(0, |s| s.as_str().parse().unwrap());
        let time = hour_with_meridian(hour, c.get(4).map(|m| m.as_str()))
            .and_then(|h| NaiveTime::from_hms_opt(h, minute, second));
        consume(&mut text, start, end);
        if let Some(t) = time {
            clock_time = Some(t);
            recognised = true;
        }
    }
    while let Some(c) = RE_MERIDIAN.captures(&text) {
        let (start, end) = (c.get(0).unwrap().start(), c.get(0).unwrap().end());
        let hour: u32 = c[1].parse().unwrap();
        let meridian = c.get(2).or(c.get(3)).map(|m| m.as_str());
        let time =
            hour_with_meridian(hour, meridian).and_then(|h| NaiveTime::from_hms_opt(h, 0, 0));
        consume(&mut text, start, end);
        if let Some(t) = time {
            clock_time = Some(t);
            recognised = true;
        }
    }
    while let Some(m) = RE_NAMED_TIME.find(&text) {
        let (start, end) = (m.start(), m.end());
        let hour = NAMED_TIMES
            .iter()
            .find(|(n, _)| *n == m.as_str())
            .map(|(_, h)| *h)
            .unwrap();
        named_time = NaiveTime::from_hms_opt(hour, 0, 0);
        recognised = true;
        consume(&mut text, start, end);
    }
    let time_of_day = clock_time.or(named_time);

    // Dates. The first date phrase found wins.
    let mut date: Option<DateSpec> = None;
    let mut found_date = |spec: Option<DateSpec>, recognised: &mut bool| {
        if spec.is_some() {
            *recognised = true;
            if date.is_none() {
                date = spec;
            }
        }
    };

    while let Some(c) = RE_ISO_DATE.captures(&text) {
        let (start, end) = (c.get(0).unwrap().start(), c.get(0).unwrap().end());
        let spec = NaiveDate::from_ymd_opt(
            c[1].parse().unwrap(),
            c[2].parse().unwrap(),
            c[3].parse().unwrap(),
        )
        .map(DateSpec::KeepTime);
        found_date(spec, &mut recognised);
        consume(&mut text, start, end);
    }
    while let Some(c) = RE_SLASH_DATE.captures(&text) {
        let (start, end) = (c.get(0).unwrap().start(), c.get(0).unwrap().end());
        let (month, day): (u32, u32) = (c[1].parse().unwrap(), c[2].parse().unwrap());
        let spec = match c.get(3) {
            Some(y) => NaiveDate::from_ymd_opt(expand_year(y.as_str()), month, day),
            None => upcoming(today, month, day),
        }
        .map(DateSpec::KeepTime);
        found_date(spec, &mut recognised);
        consume(&mut text, start, end);
    }
    for (re, month_group, day_group) in [(&*RE_MONTH_DAY, 1, 2), (&*RE_DAY_MONTH, 2, 1)] {
        while let Some(c) = re.captures(&text) {
            let (start, end) = (c.get(0).unwrap().start(), c.get(0).unwrap().end());
            let month = month_of(&c[month_group]);
            let day: u32 = c[day_group].parse().unwrap();
            let spec = match c.get(3) {
                Some(y) => NaiveDate::from_ymd_opt(expand_year(y.as_str()), month, day),
                None => upcoming(today, month, day),
            }
            .map(DateSpec::KeepTime);
            found_date(spec, &mut recognised);
            consume(&mut text, start, end);
        }
    }
    while let Some(c) = RE_DAY_OFFSET.captures(&text) {
        let (start, end) = (c.get(0).unwrap().start(), c.get(0).unwrap().end());
        let offset = match &c[1] {
            "today" => 0,
            "tomorrow" => 1,
            _ => -1,
        };
        found_date(
            Some(DateSpec::StartOfDay(today + Duration::days(offset))),
            &mut recognised,
        );
        consume(&mut text, start, end);
    }
    while let Some(c) = RE_MODIFIED_WEEKDAY.captures(&text) {
        let (start, end) = (c.get(0).unwrap().start(), c.get(0).unwrap().end());
        let target = weekday_of(&c[2]).num_days_from_monday() as i64;
        let week = match &c[1] {
            "this" => 0,
            "next" => 1,
            _ => -1,
        };
        let day = week_start(today) + Duration::days(7 * week + target);
        found_date(Some(DateSpec::StartOfDay(day)), &mut recognised);
        consume(&mut text, start, end);
    }
    while let Some(c) = RE_WEEKDAY.captures(&text) {
        let (start, end) = (c.get(0).unwrap().start(), c.get(0).unwrap().end());
        let target = weekday_of(&c[1]).num_days_from_monday() as i64;
        let current = today.weekday().num_days_from_monday() as i64;
        let mut ahead = (target - current).rem_euclid(7);
        if ahead == 0 {
            ahead = 7;
        }
        found_date(
            Some(DateSpec::KeepTime(today + Duration::days(ahead))),
            &mut recognised,
        );
        consume(&mut text, start, end);
    }
    while let Some(c) = RE_NEXT_PERIOD.captures(&text) {
        let (start, end) = (c.get(0).unwrap().start(), c.get(0).unwrap().end());
        let forward = &c[1] == "next";
        let day = match &c[2] {
            "week" => today + Duration::days(if forward { 7 } else { -7 }),
            "month" => {
                let first = today.with_day(1).unwrap();
                if forward {
                    first + Months::new(1)
                } else {
                    first - Months::new(1)
                }
            }
            _ => {
                NaiveDate::from_ymd_opt(today.year() + if forward { 1 } else { -1 }, 1, 1).unwrap()
            }
        };
        found_date(Some(DateSpec::StartOfDay(day)), &mut recognised);
        consume(&mut text, start, end);
    }
    if let Some(m) = RE_NOW.find(&text) {
        let (start, end) = (m.start(), m.end());
        recognised = true;
        consume(&mut text, start, end);
    }

    // Relative durations ("in 2 hours and 15 minutes"). Ignored when a date
    // phrase is present, as in parsedatetime ("tomorrow in 1 hour" = tomorrow 09:00).
    let mut seconds = 0f64;
    let mut months = 0i64;
    for c in RE_DURATION.captures_iter(&text) {
        let Some(unit) = unit_for(&c[2]) else {
            continue;
        };
        let amount = match c[1].parse::<f64>() {
            Ok(n) => n,
            Err(_) => NUMBER_WORDS
                .iter()
                .find(|(w, _)| *w == &c[1])
                .map(|(_, n)| *n)
                .unwrap(),
        };
        recognised = true;
        match unit {
            Unit::Seconds => seconds += amount,
            Unit::Minutes => seconds += amount * 60.0,
            Unit::Hours => seconds += amount * 3600.0,
            Unit::Days => seconds += amount * 86_400.0,
            Unit::Weeks => seconds += amount * 7.0 * 86_400.0,
            Unit::Months => months += amount as i64,
            Unit::Years => months += amount as i64 * 12,
        }
    }

    if !recognised {
        return None;
    }

    let mut result = match date {
        Some(DateSpec::StartOfDay(d)) => d.and_hms_opt(9, 0, 0)?,
        Some(DateSpec::KeepTime(d)) => d.and_time(now.time()),
        None => {
            let shifted = if months >= 0 {
                now.checked_add_months(Months::new(months as u32))?
            } else {
                now.checked_sub_months(Months::new((-months) as u32))?
            };
            shifted + Duration::milliseconds((seconds * 1000.0).round() as i64)
        }
    };
    if let Some(t) = time_of_day {
        result = result.date().and_time(t);
    }
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    use super::super::fixture;

    /// The Wednesday-afternoon source time of `fixture::CASES`.
    fn source() -> NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, 11, 25)
            .unwrap()
            .and_hms_opt(14, 30, 15)
            .unwrap()
    }

    fn assert_matches(cases: &[(&str, Option<&str>)], now: NaiveDateTime) {
        let mut failures = Vec::new();
        for (input, expected) in cases {
            let got = parse(input, now).map(|d| d.format("%Y-%m-%d %H:%M:%S").to_string());
            if got.as_deref() != *expected {
                failures.push(format!("{input:?}: expected {expected:?}, got {got:?}"));
            }
        }
        assert!(
            failures.is_empty(),
            "{} mismatches:\n{}",
            failures.len(),
            failures.join("\n")
        );
    }

    #[test]
    fn matches_parsedatetime_on_a_wednesday_afternoon() {
        assert_matches(fixture::CASES, source());
    }

    #[test]
    fn matches_parsedatetime_on_a_sunday_morning() {
        let now = NaiveDate::from_ymd_opt(2026, 11, 29)
            .unwrap()
            .and_hms_opt(8, 5, 9)
            .unwrap();
        assert_matches(fixture::CASES_SUNDAY_MORNING, now);
    }

    #[test]
    fn drops_sub_second_precision_of_now() {
        let now = source().with_nanosecond(123_000_000).unwrap();
        assert_eq!(
            parse("in 1 minute", now),
            Some(source() + Duration::minutes(1))
        );
    }

    #[test]
    fn unrecognised_text_fails() {
        assert_eq!(parse("", source()), None);
        assert_eq!(parse("whenever you feel like it", source()), None);
    }
}
