//! Pure scheduling logic: input parsing, the availability grid, and the
//! coarse picker choices. No Discord or database access here.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{Datelike, NaiveDate};
use regex::Regex;
use std::sync::LazyLock;

use super::constants::{MIN_PLAYERS, fmt_hour, weekday_alias};
use super::db::{Availability, DraftResponse};

/// (day ISO, start hour). Orders like the Python tuple: day, then hour.
pub type Slot = (String, i32);
pub type Grid = BTreeMap<Slot, BTreeSet<i64>>;

pub const CHOICE_ANY: &str = "any";
pub const CHOICE_CANT: &str = "cant";

static DATE_TOKEN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(\d{1,2})/(\d{1,2})$").unwrap());

/// Comma-separated M/D, e.g. "7/17,7/18" -> sorted, de-duplicated dates.
/// Today is allowed; dates that already passed this year roll to next year.
/// Any unparseable token makes the whole input invalid.
pub fn parse_dates(input: &str, today: NaiveDate) -> Option<Vec<NaiveDate>> {
    let mut result: Vec<NaiveDate> = Vec::new();
    for token in input.split(',') {
        let caps = DATE_TOKEN.captures(token.trim())?;
        let month: u32 = caps[1].parse().ok()?;
        let day: u32 = caps[2].parse().ok()?;
        let mut parsed = NaiveDate::from_ymd_opt(today.year(), month, day)?;
        if parsed < today {
            parsed = NaiveDate::from_ymd_opt(today.year() + 1, month, day)?;
        }
        if !result.contains(&parsed) {
            result.push(parsed);
        }
    }
    if result.is_empty() {
        return None;
    }
    result.sort();
    Some(result)
}

/// Match "7/17", "2026-07-17", "fri", "friday", "thurs"... to a candidate day.
pub fn match_candidate_day(candidate_days: &[NaiveDate], input: &str) -> Option<NaiveDate> {
    let token = input.trim().to_lowercase();
    for d in candidate_days {
        let forms = [
            format!("{}/{}", d.month(), d.day()),
            d.format("%Y-%m-%d").to_string(),
            d.format("%a").to_string().to_lowercase(),
            d.format("%A").to_string().to_lowercase(),
        ];
        if forms.contains(&token) {
            return Some(*d);
        }
    }
    let weekday = weekday_alias(&token)?;
    candidate_days
        .iter()
        .copied()
        .find(|d| d.weekday().num_days_from_monday() == weekday)
}

/// Responders (not out, with some availability) and the slot -> user grid.
pub fn build_grid(responses: &[DraftResponse]) -> (Vec<&DraftResponse>, Grid) {
    let responders: Vec<&DraftResponse> = responses
        .iter()
        .filter(|r| !r.is_out && !r.availability.is_empty())
        .collect();
    let mut grid = Grid::new();
    for r in &responders {
        for (day_iso, hours) in &r.availability {
            for h in hours {
                grid.entry((day_iso.clone(), *h))
                    .or_default()
                    .insert(r.user_id);
            }
        }
    }
    (responders, grid)
}

/// Slots by attendance, most first; ties by earliest day then hour.
pub fn ranked_slots(grid: &Grid) -> Vec<(&Slot, &BTreeSet<i64>)> {
    let mut ranked: Vec<_> = grid.iter().collect();
    ranked.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then_with(|| a.0.cmp(b.0)));
    ranked
}

/// The earliest slot every responder can make, if enough people are in.
pub fn proposed_slot(responder_count: usize, grid: &Grid) -> Option<Slot> {
    if responder_count == 0 || responder_count < MIN_PLAYERS {
        return None;
    }
    grid.iter()
        .filter(|(_, users)| users.len() == responder_count)
        .map(|(slot, _)| slot.clone())
        .min()
}

/// Users (not out) whose availability includes `hour` on `day_iso`.
pub fn attendees(responses: &[DraftResponse], day_iso: &str, hour: i32) -> Vec<i64> {
    responses
        .iter()
        .filter(|r| !r.is_out && r.hours_for(day_iso).contains(&hour))
        .map(|r| r.user_id)
        .collect()
}

/// (value, label) pairs shown in every day's select.
pub fn day_choices(hour_start: i32, hour_end: i32) -> Vec<(String, String)> {
    let mut choices = vec![
        (CHOICE_ANY.to_string(), "Anytime".to_string()),
        (CHOICE_CANT.to_string(), "Can't make it".to_string()),
    ];
    choices.extend(((hour_start + 1)..=hour_end).map(|h| {
        (
            format!("after:{h}"),
            format!("Anytime after {}", fmt_hour(h)),
        )
    }));
    choices
}

pub fn hours_for_choice(value: &str, hour_start: i32, hour_end: i32) -> Vec<i32> {
    match value {
        CHOICE_ANY => (hour_start..=hour_end).collect(),
        CHOICE_CANT => vec![],
        other => match other.split(':').nth(1).and_then(|h| h.parse::<i32>().ok()) {
            Some(start) => (start..=hour_end).collect(),
            None => vec![],
        },
    }
}

/// Map stored hours back to a choice value (for select defaults and summaries).
pub fn choice_for(hours: Option<&Vec<i32>>, hour_start: i32, hour_end: i32) -> Option<String> {
    let hours = hours?;
    if hours.is_empty() {
        return Some(CHOICE_CANT.into());
    }
    if *hours == (hours[0]..=hour_end).collect::<Vec<_>>() {
        return Some(if hours[0] <= hour_start {
            CHOICE_ANY.into()
        } else {
            format!("after:{}", hours[0])
        });
    }
    None
}

/// Only days with hours count as availability.
pub fn submitted_availability(selections: &Availability) -> Availability {
    selections
        .iter()
        .filter(|(_, h)| !h.is_empty())
        .map(|(d, h)| (d.clone(), h.clone()))
        .collect()
}

/// Lowercased `name` matching for `/draft <cmd> draft:...`: exact id or name,
/// then substring of the name. Input sessions are newest first.
pub fn match_session<'a, T>(
    sessions: &'a [T],
    token: &str,
    id: impl Fn(&T) -> i32,
    name: impl Fn(&T) -> &str,
) -> Option<&'a T> {
    let token = token.trim().to_lowercase();
    sessions
        .iter()
        .find(|s| id(s).to_string() == token || name(s).to_lowercase() == token)
        .or_else(|| {
            sessions
                .iter()
                .find(|s| name(s).to_lowercase().contains(&token))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDateTime;

    fn day(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    fn resp(user_id: i64, is_out: bool, avail: &[(&str, &[i32])]) -> DraftResponse {
        DraftResponse {
            id: 0,
            session_id: 1,
            user_id,
            is_out,
            availability: avail
                .iter()
                .map(|(d, h)| (d.to_string(), h.to_vec()))
                .collect(),
            note: None,
            updated_at: NaiveDateTime::default(),
        }
    }

    #[test]
    fn parses_dates() {
        let today = day(2026, 7, 10);
        assert_eq!(
            parse_dates("7/17,7/18", today),
            Some(vec![day(2026, 7, 17), day(2026, 7, 18)])
        );
        assert_eq!(
            parse_dates(" 7/18 , 7/17,7/17", today),
            Some(vec![day(2026, 7, 17), day(2026, 7, 18)])
        );
        assert_eq!(
            parse_dates("7/10", today),
            Some(vec![day(2026, 7, 10)]),
            "today allowed"
        );
        assert_eq!(
            parse_dates("1/2", today),
            Some(vec![day(2027, 1, 2)]),
            "past rolls over"
        );
        assert_eq!(parse_dates("7/17,", today), None);
        assert_eq!(parse_dates("fri", today), None);
        assert_eq!(parse_dates("2/30", today), None);
        assert_eq!(parse_dates("13/1", today), None);
        assert_eq!(
            parse_dates("2/29", day(2028, 3, 1)),
            None,
            "rolls to 2029, no Feb 29"
        );
        assert_eq!(
            parse_dates("2/29", day(2028, 1, 1)),
            Some(vec![day(2028, 2, 29)])
        );
        assert_eq!(parse_dates("007/1", today), None);
    }

    #[test]
    fn matches_candidate_days() {
        let days = [day(2026, 7, 17), day(2026, 7, 18)]; // Fri, Sat
        assert_eq!(match_candidate_day(&days, "7/17"), Some(days[0]));
        assert_eq!(match_candidate_day(&days, "2026-07-18"), Some(days[1]));
        assert_eq!(match_candidate_day(&days, " FRI "), Some(days[0]));
        assert_eq!(match_candidate_day(&days, "saturday"), Some(days[1]));
        assert_eq!(match_candidate_day(&days, "sat"), Some(days[1]));
        assert_eq!(match_candidate_day(&days, "07/17"), None);
        assert_eq!(match_candidate_day(&days, "sun"), None);
        assert_eq!(match_candidate_day(&days, "thurs"), None);
    }

    #[test]
    fn builds_grid_and_proposal() {
        let rs = vec![
            resp(
                1,
                false,
                &[("2026-07-17", &[18, 19]), ("2026-07-18", &[20])],
            ),
            resp(2, false, &[("2026-07-17", &[19])]),
            resp(3, true, &[]),
            resp(4, false, &[]),
        ];
        let (responders, grid) = build_grid(&rs);
        assert_eq!(
            responders.iter().map(|r| r.user_id).collect::<Vec<_>>(),
            vec![1, 2]
        );
        assert_eq!(
            grid[&("2026-07-17".to_string(), 19)],
            BTreeSet::from([1, 2])
        );
        assert_eq!(grid.len(), 3);

        let ranked = ranked_slots(&grid);
        assert_eq!(ranked[0].0, &("2026-07-17".to_string(), 19));
        assert_eq!(ranked[1].0, &("2026-07-17".to_string(), 18));
        assert_eq!(ranked[2].0, &("2026-07-18".to_string(), 20));

        // too few players for a proposal
        assert_eq!(proposed_slot(2, &grid), None);
        assert_eq!(attendees(&rs, "2026-07-17", 19), vec![1, 2]);
        assert_eq!(attendees(&rs, "2026-07-18", 20), vec![1]);
    }

    #[test]
    fn proposes_earliest_universal_slot() {
        let both: &[i32] = &[18, 20];
        let rs: Vec<_> = (1..=6)
            .map(|u| resp(u, false, &[("2026-07-18", both), ("2026-07-17", &[21])]))
            .collect();
        let (responders, grid) = build_grid(&rs);
        assert_eq!(
            proposed_slot(responders.len(), &grid),
            Some(("2026-07-17".to_string(), 21))
        );
        assert_eq!(proposed_slot(0, &Grid::new()), None);

        let mut rs = rs;
        rs.push(resp(7, false, &[("2026-07-19", &[12])]));
        let (responders, grid) = build_grid(&rs);
        assert_eq!(
            proposed_slot(responders.len(), &grid),
            None,
            "no slot works for all 7"
        );
    }

    #[test]
    fn picker_choices() {
        let choices = day_choices(12, 22);
        assert_eq!(choices.len(), 12);
        assert_eq!(choices[0], ("any".into(), "Anytime".into()));
        assert_eq!(choices[1], ("cant".into(), "Can't make it".into()));
        assert_eq!(choices[2], ("after:13".into(), "Anytime after 1 PM".into()));
        assert_eq!(choices.last().unwrap().0, "after:22");
        assert_eq!(day_choices(0, 23).len(), 25, "Discord's select option cap");

        assert_eq!(
            hours_for_choice("any", 12, 22),
            (12..=22).collect::<Vec<_>>()
        );
        assert_eq!(hours_for_choice("cant", 12, 22), Vec::<i32>::new());
        assert_eq!(hours_for_choice("after:20", 12, 22), vec![20, 21, 22]);

        assert_eq!(choice_for(None, 12, 22), None);
        assert_eq!(choice_for(Some(&vec![]), 12, 22).as_deref(), Some("cant"));
        assert_eq!(
            choice_for(Some(&(12..=22).collect()), 12, 22).as_deref(),
            Some("any")
        );
        assert_eq!(
            choice_for(Some(&vec![20, 21, 22]), 12, 22).as_deref(),
            Some("after:20")
        );
        assert_eq!(choice_for(Some(&vec![18, 20]), 12, 22), None);
    }

    #[test]
    fn submitted_drops_empty_days() {
        let mut sel = Availability::new();
        sel.insert("2026-07-17".into(), vec![]);
        sel.insert("2026-07-18".into(), vec![20]);
        let sub = submitted_availability(&sel);
        assert_eq!(sub.len(), 1);
        assert!(sub.contains_key("2026-07-18"));
    }

    #[test]
    fn matches_sessions() {
        let sessions = vec![(3, "Saturday Cube"), (2, "Friday Draft"), (1, "Draft")];
        fn id(s: &(i32, &'static str)) -> i32 {
            s.0
        }
        fn name<'a>(s: &'a (i32, &'static str)) -> &'a str {
            s.1
        }
        assert_eq!(match_session(&sessions, "2", id, name).unwrap().0, 2);
        assert_eq!(
            match_session(&sessions, "draft", id, name).unwrap().0,
            1,
            "exact name beats substring"
        );
        assert_eq!(match_session(&sessions, "CUBE", id, name).unwrap().0, 3);
        assert_eq!(
            match_session(&sessions, "raft", id, name).unwrap().0,
            2,
            "newest substring match"
        );
        assert!(match_session(&sessions, "nope", id, name).is_none());
    }
}
