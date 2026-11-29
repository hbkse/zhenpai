//! Embed builders (announcement + availability grid). Pure: names are passed in.

use std::collections::HashMap;

use poise::serenity_prelude as serenity;

use super::constants::{TIMEZONE_LABEL, describe_hours, discord_timestamp, fmt_day, fmt_hour};
use super::db::{DraftResponse, DraftSession};
use super::logic::{build_grid, ranked_slots};

pub const BLURPLE: u32 = 0x5865F2;

/// Python `s[:n]`: truncate to `n` characters.
pub fn truncate(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// Display name for a user id, falling back to `<id>` like the Python bot.
pub fn display_name(names: &HashMap<i64, String>, uid: i64) -> String {
    names
        .get(&uid)
        .cloned()
        .unwrap_or_else(|| format!("<{uid}>"))
}

pub fn announcement_description(session: &DraftSession) -> String {
    let days_line = session
        .candidate_days
        .iter()
        .map(|d| fmt_day(*d))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "**Candidate days:** {days_line}\n**Deciding:** {} ({})\n\nClick **Set availability** and say when you could make it each day. Can't make it at all? **Out this week** is one click.",
        discord_timestamp(session.deadline, 'F'),
        discord_timestamp(session.deadline, 'R'),
    )
}

pub fn announcement_embed(
    session: &DraftSession,
    responses: &[DraftResponse],
    waiting_count: Option<usize>,
) -> serenity::CreateEmbed {
    let responded = responses
        .iter()
        .filter(|r| !r.is_out && !r.availability.is_empty())
        .count();
    let outs = responses.iter().filter(|r| r.is_out).count();
    let mut embed = serenity::CreateEmbed::new()
        .title(format!("Scheduling: {}", session.name))
        .description(announcement_description(session))
        .colour(BLURPLE)
        .field("Responded", responded.to_string(), true)
        .field("Out", outs.to_string(), true);
    if let Some(waiting) = waiting_count {
        embed = embed.field("Waiting on", waiting.to_string(), true);
    }
    embed.footer(serenity::CreateEmbedFooter::new(format!(
        "The organizer confirms a time once everyone responds or the deadline hits • listed times are {TIMEZONE_LABEL}"
    )))
}

/// One embed field: (name, value, inline).
pub type Field = (String, String, bool);

/// The availability grid as plain data, so it can be tested without serenity.
#[derive(Debug, PartialEq)]
pub struct GridView {
    pub title: String,
    pub description: String,
    pub footer: String,
    pub fields: Vec<Field>,
}

pub fn grid_view(
    session: &DraftSession,
    responses: &[DraftResponse],
    non_responder_names: &[String],
    names: &HashMap<i64, String>,
) -> GridView {
    let (responders, grid) = build_grid(responses);
    let outs: Vec<&DraftResponse> = responses.iter().filter(|r| r.is_out).collect();

    let mut description = String::new();
    if let Some(((day_iso, hour), users)) = ranked_slots(&grid).first() {
        let everyone = if users.len() == responders.len() {
            " — works for everyone"
        } else {
            ""
        };
        let day = chrono::NaiveDate::parse_from_str(day_iso, "%Y-%m-%d")
            .map(fmt_day)
            .unwrap_or_else(|_| day_iso.clone());
        description = format!(
            "Best slot: **{day} {}** ({}/{} responders{everyone})",
            fmt_hour(*hour),
            users.len(),
            responders.len()
        );
    }

    let mut fields: Vec<Field> = Vec::new();
    for day in &session.candidate_days {
        let day_iso = day.format("%Y-%m-%d").to_string();
        let lines: Vec<String> = responders
            .iter()
            .filter(|r| !r.hours_for(&day_iso).is_empty())
            .map(|r| {
                format!(
                    "**{}** — {}",
                    display_name(names, r.user_id),
                    describe_hours(r.hours_for(&day_iso), session.hour_start, session.hour_end)
                )
            })
            .collect();
        let value = truncate(&lines.join("\n"), 1024);
        let value = if value.is_empty() {
            "*nobody available*".to_string()
        } else {
            value
        };
        fields.push((fmt_day(*day), value, false));
    }

    if !outs.is_empty() {
        let mut out_names: Vec<String> = outs
            .iter()
            .map(|r| display_name(names, r.user_id))
            .collect();
        out_names.sort();
        fields.push((
            format!("Out ({})", outs.len()),
            truncate(&out_names.join(", "), 1024),
            false,
        ));
    }
    let notes: Vec<String> = responses
        .iter()
        .filter_map(|r| {
            r.note
                .as_ref()
                .filter(|n| !n.is_empty())
                .map(|n| format!("**{}**: {n}", display_name(names, r.user_id)))
        })
        .collect();
    if !notes.is_empty() {
        fields.push(("Notes".into(), truncate(&notes.join("\n"), 1024), false));
    }
    if !non_responder_names.is_empty() {
        let mut sorted = non_responder_names.to_vec();
        sorted.sort();
        fields.push((
            format!("No response ({})", sorted.len()),
            truncate(&sorted.join(", "), 1024),
            false,
        ));
    }
    if session.status == "decided"
        && let Some(picked) = session.picked_slot
    {
        fields.push(("Locked in".into(), discord_timestamp(picked, 'F'), false));
    }

    GridView {
        title: format!(
            "{} — {} in, {} out",
            session.name,
            responders.len(),
            outs.len()
        ),
        description,
        footer: format!("Listed times are {TIMEZONE_LABEL}"),
        fields,
    }
}

pub fn grid_embed(
    session: &DraftSession,
    responses: &[DraftResponse],
    non_responder_names: &[String],
    names: &HashMap<i64, String>,
) -> serenity::CreateEmbed {
    let view = grid_view(session, responses, non_responder_names, names);
    let mut embed = serenity::CreateEmbed::new()
        .title(view.title)
        .colour(BLURPLE)
        .footer(serenity::CreateEmbedFooter::new(view.footer));
    if !view.description.is_empty() {
        embed = embed.description(view.description);
    }
    for (name, value, inline) in view.fields {
        embed = embed.field(name, value, inline);
    }
    embed
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{NaiveDate, NaiveDateTime};

    fn day(m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, m, d).unwrap()
    }

    fn session() -> DraftSession {
        DraftSession {
            id: 1,
            guild_id: 1,
            channel_id: 2,
            announcement_message_id: Some(3),
            organizer_id: 4,
            role_id: 5,
            name: "Friday Draft".into(),
            candidate_days: vec![day(7, 17), day(7, 18)],
            hour_start: 12,
            hour_end: 22,
            deadline: day(7, 16).and_hms_opt(0, 0, 0).unwrap(),
            status: "collecting".into(),
            reminder_stage: 0,
            day_of_reminder_sent: false,
            picked_slot: None,
            created_at: NaiveDateTime::default(),
        }
    }

    fn resp(
        user_id: i64,
        is_out: bool,
        avail: &[(&str, Vec<i32>)],
        note: Option<&str>,
    ) -> DraftResponse {
        DraftResponse {
            id: 0,
            session_id: 1,
            user_id,
            is_out,
            availability: avail
                .iter()
                .map(|(d, h)| (d.to_string(), h.clone()))
                .collect(),
            note: note.map(String::from),
            updated_at: NaiveDateTime::default(),
        }
    }

    #[test]
    fn grid_matches_python_layout() {
        let names: HashMap<i64, String> = [
            (1, "alice".to_string()),
            (2, "bob".to_string()),
            (3, "carl".to_string()),
        ]
        .into();
        let rs = vec![
            resp(
                1,
                false,
                &[("2026-07-17", (12..=22).collect())],
                Some("bring cards"),
            ),
            resp(2, false, &[("2026-07-17", (15..=22).collect())], None),
            resp(3, true, &[], None),
            resp(9, true, &[], Some("sorry")),
        ];
        let v = grid_view(&session(), &rs, &["zed".into(), "amy".into()], &names);
        assert_eq!(v.title, "Friday Draft — 2 in, 2 out");
        assert_eq!(
            v.description,
            "Best slot: **Fri Jul 17 3 PM** (2/2 responders — works for everyone)"
        );
        assert_eq!(v.footer, "Listed times are US Central");
        assert_eq!(
            v.fields,
            vec![
                (
                    "Fri Jul 17".into(),
                    "**alice** — anytime\n**bob** — after 3 PM".into(),
                    false
                ),
                ("Sat Jul 18".into(), "*nobody available*".into(), false),
                ("Out (2)".into(), "<9>, carl".into(), false),
                (
                    "Notes".into(),
                    "**alice**: bring cards\n**<9>**: sorry".into(),
                    false
                ),
                ("No response (2)".into(), "amy, zed".into(), false),
            ]
        );
    }

    #[test]
    fn grid_shows_locked_in_and_partial_best() {
        let mut s = session();
        s.status = "decided".into();
        s.picked_slot = Some(day(7, 18).and_hms_opt(1, 0, 0).unwrap());
        let rs = vec![
            resp(1, false, &[("2026-07-17", vec![20])], None),
            resp(2, false, &[("2026-07-18", vec![20])], None),
            resp(3, false, &[("2026-07-18", vec![20, 21])], None),
        ];
        let v = grid_view(&s, &rs, &[], &HashMap::new());
        assert_eq!(
            v.description,
            "Best slot: **Sat Jul 18 8 PM** (2/3 responders)"
        );
        assert_eq!(
            v.fields.last().unwrap(),
            &(
                "Locked in".to_string(),
                "<t:1784336400:F>".to_string(),
                false
            )
        );
        assert_eq!(v.fields[1].1, "**<2>** — 8 PM\n**<3>** — 8 PM, 9 PM");
    }

    #[test]
    fn empty_grid_has_no_description() {
        let v = grid_view(&session(), &[], &[], &HashMap::new());
        assert_eq!(v.title, "Friday Draft — 0 in, 0 out");
        assert!(v.description.is_empty());
        assert_eq!(v.fields.len(), 2);
    }

    #[test]
    fn announcement_text() {
        let d = announcement_description(&session());
        assert!(d.starts_with("**Candidate days:** Fri Jul 17, Sat Jul 18\n**Deciding:** <t:"));
        assert!(d.ends_with("Can't make it at all? **Out this week** is one click."));
    }

    #[test]
    fn truncates_by_chars() {
        assert_eq!(truncate("ééé", 2), "éé");
        assert_eq!(truncate("ab", 5), "ab");
    }
}
