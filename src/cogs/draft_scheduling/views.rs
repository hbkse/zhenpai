//! Buttons, selects and the note modal (port of views.py).
//!
//! discord.py views hold state on Python objects; here every component's
//! custom_id says what it is, and the one piece of per-user state (the
//! availability picker being filled in) lives in `PICKERS`.
//!
//! custom_ids:
//! - `draftsched:avail:{session}` / `draftsched:out:{session}`: announcement
//!   buttons (same ids as the Python bot, so old announcements keep working)
//! - `draftsched:pick:{key}:day:{iso}` / `:submit` / `:note`: availability picker
//! - `draftsched:pnote:{key}`: the note modal
//! - `draftsched:org:{session}:slot` / `:confirm:{iso}:{hour}` / `:cancel`:
//!   the organizer's DM

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use chrono::NaiveDate;
use poise::serenity_prelude as serenity;

use super::constants::{TIMEZONE_LABEL, fmt_day, fmt_hour};
use super::db::{self, Availability, DraftSession};
use super::logic::{
    CHOICE_CANT, choice_for, day_choices, hours_for_choice, submitted_availability,
};
use crate::bot::{Data, Error};

pub const PREFIX: &str = "draftsched:";
const PICKER_TIMEOUT: Duration = Duration::from_secs(15 * 60);

/// An ephemeral availability picker one user is filling in.
#[derive(Debug, Clone)]
pub struct Picker {
    pub user_id: u64,
    pub session: DraftSession,
    pub selections: Availability,
    pub note: Option<String>,
    expires_at: Instant,
}

impl Picker {
    pub fn new(user_id: u64, session: DraftSession, existing: Option<db::DraftResponse>) -> Self {
        let (selections, note) = match existing {
            Some(r) if !r.is_out => (r.availability, r.note),
            _ => (Availability::new(), None),
        };
        Self {
            user_id,
            session,
            selections,
            note,
            expires_at: Instant::now() + PICKER_TIMEOUT,
        }
    }

    fn choice_for(&self, day_iso: &str) -> Option<String> {
        choice_for(
            self.selections.get(day_iso),
            self.session.hour_start,
            self.session.hour_end,
        )
    }

    pub fn instructions() -> String {
        format!(
            "For each day, say when you could start (times are {TIMEZONE_LABEL}). Days you leave blank count as can't make it. Hit **Submit** when done."
        )
    }

    pub fn summary(&self) -> String {
        let labels: HashMap<String, String> =
            day_choices(self.session.hour_start, self.session.hour_end)
                .into_iter()
                .collect();
        let lines: Vec<String> = self
            .session
            .candidate_days
            .iter()
            .filter_map(|day| {
                let choice = self.choice_for(&iso(*day))?;
                if choice == CHOICE_CANT {
                    return None;
                }
                Some(format!("**{}**: {}", fmt_day(*day), labels.get(&choice)?))
            })
            .collect();
        if lines.is_empty() {
            "no days selected".into()
        } else {
            lines.join("\n")
        }
    }

    pub fn components(&self, key: u64) -> Vec<serenity::CreateActionRow> {
        let mut rows: Vec<serenity::CreateActionRow> = self
            .session
            .candidate_days
            .iter()
            .map(|day| {
                let day_iso = iso(*day);
                let current = self.choice_for(&day_iso);
                let options = day_choices(self.session.hour_start, self.session.hour_end)
                    .into_iter()
                    .map(|(value, label)| {
                        let default = current.as_deref() == Some(value.as_str());
                        serenity::CreateSelectMenuOption::new(label, value)
                            .default_selection(default)
                    })
                    .collect();
                serenity::CreateActionRow::SelectMenu(
                    serenity::CreateSelectMenu::new(
                        format!("{PREFIX}pick:{key}:day:{day_iso}"),
                        serenity::CreateSelectMenuKind::String { options },
                    )
                    .placeholder(format!("{} — when could you start?", fmt_day(*day)))
                    .min_values(0)
                    .max_values(1),
                )
            })
            .collect();
        rows.push(serenity::CreateActionRow::Buttons(vec![
            serenity::CreateButton::new(format!("{PREFIX}pick:{key}:submit"))
                .label("Submit")
                .style(serenity::ButtonStyle::Success),
            serenity::CreateButton::new(format!("{PREFIX}pick:{key}:note"))
                .label("Add note")
                .style(serenity::ButtonStyle::Secondary),
        ]));
        rows
    }
}

static PICKERS: LazyLock<Mutex<HashMap<u64, Picker>>> = LazyLock::new(Default::default);

/// Like a discord.py view timeout: the picker dies 15 minutes after its last use.
fn take_picker(key: u64, user_id: u64) -> Option<Picker> {
    let mut pickers = PICKERS.lock().unwrap();
    let alive = pickers
        .get(&key)
        .is_some_and(|p| p.expires_at > Instant::now() && p.user_id == user_id);
    if !alive {
        return None;
    }
    let picker = pickers.get_mut(&key)?;
    picker.expires_at = Instant::now() + PICKER_TIMEOUT;
    Some(picker.clone())
}

fn store_picker(key: u64, picker: Picker) {
    PICKERS.lock().unwrap().insert(key, picker);
}

fn drop_picker(key: u64) {
    PICKERS.lock().unwrap().remove(&key);
}

pub fn prune_expired_pickers() {
    let now = Instant::now();
    PICKERS.lock().unwrap().retain(|_, p| p.expires_at > now);
}

fn iso(day: NaiveDate) -> String {
    day.format("%Y-%m-%d").to_string()
}

pub fn announcement_components(session_id: i32) -> Vec<serenity::CreateActionRow> {
    vec![serenity::CreateActionRow::Buttons(vec![
        serenity::CreateButton::new(format!("{PREFIX}avail:{session_id}"))
            .label("Set availability")
            .style(serenity::ButtonStyle::Primary),
        serenity::CreateButton::new(format!("{PREFIX}out:{session_id}"))
            .label("Out this week")
            .style(serenity::ButtonStyle::Secondary),
    ])]
}

/// The organizer's DM: quick-pick select (row 0), then Cancel / Confirm (row 1).
pub fn organizer_components(
    session_id: i32,
    slot_options: Vec<(String, String)>,
    proposed: Option<&(String, i32)>,
) -> Vec<serenity::CreateActionRow> {
    let mut rows = Vec::new();
    if !slot_options.is_empty() {
        let options = slot_options
            .into_iter()
            .map(|(label, value)| serenity::CreateSelectMenuOption::new(label, value))
            .collect();
        rows.push(serenity::CreateActionRow::SelectMenu(
            serenity::CreateSelectMenu::new(
                format!("{PREFIX}org:{session_id}:slot"),
                serenity::CreateSelectMenuKind::String { options },
            )
            .placeholder("Pick a slot to lock in")
            .min_values(1)
            .max_values(1),
        ));
    }
    let mut buttons = vec![
        serenity::CreateButton::new(format!("{PREFIX}org:{session_id}:cancel"))
            .label("Cancel this week")
            .style(serenity::ButtonStyle::Danger),
    ];
    if let Some((day_iso, hour)) = proposed {
        let label = match NaiveDate::parse_from_str(day_iso, "%Y-%m-%d") {
            Ok(d) => format!("Confirm {} {}", fmt_day(d), fmt_hour(*hour)),
            Err(_) => format!("Confirm {day_iso} {}", fmt_hour(*hour)),
        };
        buttons.push(
            serenity::CreateButton::new(format!(
                "{PREFIX}org:{session_id}:confirm:{day_iso}:{hour}"
            ))
            .label(label)
            .style(serenity::ButtonStyle::Success),
        );
    }
    rows.push(serenity::CreateActionRow::Buttons(buttons));
    rows
}

fn message(text: impl Into<String>) -> serenity::CreateInteractionResponseMessage {
    serenity::CreateInteractionResponseMessage::new().content(text)
}

async fn respond_ephemeral(
    ctx: &serenity::Context,
    c: &serenity::ComponentInteraction,
    text: impl Into<String>,
) -> Result<(), Error> {
    c.create_response(
        ctx,
        serenity::CreateInteractionResponse::Message(message(text).ephemeral(true)),
    )
    .await?;
    Ok(())
}

/// Replace the message the component sits on, dropping its components.
async fn update_closing(
    ctx: &serenity::Context,
    c: &serenity::ComponentInteraction,
    text: impl Into<String>,
) -> Result<(), Error> {
    c.create_response(
        ctx,
        serenity::CreateInteractionResponse::UpdateMessage(message(text).components(vec![])),
    )
    .await?;
    Ok(())
}

async fn picker_expired(
    ctx: &serenity::Context,
    c: &serenity::ComponentInteraction,
) -> Result<(), Error> {
    respond_ephemeral(
        ctx,
        c,
        "This picker expired. Click **Set availability** again.",
    )
    .await
}

pub async fn handle_component(
    ctx: &serenity::Context,
    data: &Data,
    c: &serenity::ComponentInteraction,
) -> Result<(), Error> {
    let id = c.data.custom_id.strip_prefix(PREFIX).unwrap_or_default();
    let parts: Vec<&str> = id.split(':').collect();
    match parts.as_slice() {
        ["avail", sid] => on_set_availability(ctx, data, c, sid.parse()?).await,
        ["out", sid] => on_out(ctx, data, c, sid.parse()?).await,
        ["pick", key, "day", day_iso] => on_day_select(ctx, c, key.parse()?, day_iso).await,
        ["pick", key, "submit"] => on_submit(ctx, data, c, key.parse()?).await,
        ["pick", key, "note"] => on_add_note(ctx, c, key.parse()?).await,
        ["org", sid, "slot"] => {
            let value = selected_value(c).unwrap_or_default();
            let Some((day_iso, hour)) = value.split_once('|') else {
                return Ok(());
            };
            resolve(ctx, data, c, sid.parse()?, day_iso, hour.parse()?).await
        }
        ["org", sid, "confirm", day_iso, hour] => {
            resolve(ctx, data, c, sid.parse()?, day_iso, hour.parse()?).await
        }
        ["org", sid, "cancel"] => on_cancel_week(ctx, data, c, sid.parse()?).await,
        _ => {
            tracing::warn!("unknown draft scheduling component {}", c.data.custom_id);
            Ok(())
        }
    }
}

fn selected_value(c: &serenity::ComponentInteraction) -> Option<String> {
    match &c.data.kind {
        serenity::ComponentInteractionDataKind::StringSelect { values } => values.first().cloned(),
        _ => None,
    }
}

/// Announcement buttons only work while the session is collecting.
async fn open_session(
    ctx: &serenity::Context,
    data: &Data,
    c: &serenity::ComponentInteraction,
    session_id: i32,
) -> Result<Option<DraftSession>, Error> {
    match db::get_session(&data.pool, session_id).await? {
        Some(s) if s.status == "collecting" => Ok(Some(s)),
        _ => {
            respond_ephemeral(ctx, c, "Scheduling for this draft is closed.").await?;
            Ok(None)
        }
    }
}

async fn on_set_availability(
    ctx: &serenity::Context,
    data: &Data,
    c: &serenity::ComponentInteraction,
    session_id: i32,
) -> Result<(), Error> {
    let Some(session) = open_session(ctx, data, c, session_id).await? else {
        return Ok(());
    };
    let existing = db::get_response(&data.pool, session.id, c.user.id.get() as i64).await?;
    let key = c.id.get();
    let picker = Picker::new(c.user.id.get(), session, existing);
    let components = picker.components(key);
    store_picker(key, picker);
    c.create_response(
        ctx,
        serenity::CreateInteractionResponse::Message(
            message(Picker::instructions())
                .components(components)
                .ephemeral(true),
        ),
    )
    .await?;
    Ok(())
}

async fn on_out(
    ctx: &serenity::Context,
    data: &Data,
    c: &serenity::ComponentInteraction,
    session_id: i32,
) -> Result<(), Error> {
    let Some(session) = open_session(ctx, data, c, session_id).await? else {
        return Ok(());
    };
    db::upsert_out(&data.pool, session.id, c.user.id.get() as i64).await?;
    respond_ephemeral(
        ctx,
        c,
        "Got it, you're marked as out this week. Click **Set availability** if that changes.",
    )
    .await?;
    super::update_announcement(ctx, data, session.id).await?;
    super::maybe_decide_early(ctx, data, session.id).await
}

async fn on_day_select(
    ctx: &serenity::Context,
    c: &serenity::ComponentInteraction,
    key: u64,
    day_iso: &str,
) -> Result<(), Error> {
    let Some(mut picker) = take_picker(key, c.user.id.get()) else {
        return picker_expired(ctx, c).await;
    };
    match selected_value(c) {
        Some(value) => {
            let hours =
                hours_for_choice(&value, picker.session.hour_start, picker.session.hour_end);
            picker.selections.insert(day_iso.to_string(), hours);
        }
        None => {
            picker.selections.remove(day_iso);
        }
    }
    store_picker(key, picker);
    c.create_response(ctx, serenity::CreateInteractionResponse::Acknowledge)
        .await?;
    Ok(())
}

async fn on_submit(
    ctx: &serenity::Context,
    data: &Data,
    c: &serenity::ComponentInteraction,
    key: u64,
) -> Result<(), Error> {
    let Some(picker) = take_picker(key, c.user.id.get()) else {
        return picker_expired(ctx, c).await;
    };
    match db::get_session(&data.pool, picker.session.id).await? {
        Some(s) if s.status == "collecting" => {}
        _ => {
            drop_picker(key);
            return update_closing(
                ctx,
                c,
                "Scheduling for this draft has closed in the meantime, sorry!",
            )
            .await;
        }
    }

    let availability = submitted_availability(&picker.selections);
    if availability.is_empty() {
        return respond_ephemeral(
            ctx,
            c,
            "No days work for you — if that's right, use **Out this week** instead.",
        )
        .await;
    }

    db::upsert_availability(
        &data.pool,
        picker.session.id,
        c.user.id.get() as i64,
        &availability,
        picker.note.as_deref(),
    )
    .await?;
    let note_line = picker
        .note
        .as_ref()
        .map(|n| format!("\nNote: *{n}*"))
        .unwrap_or_default();
    drop_picker(key);
    update_closing(
        ctx,
        c,
        format!(
            "Availability saved:\n{}{note_line}\n\nYou can click **Set availability** again any time before the deadline to change it.",
            picker.summary()
        ),
    )
    .await?;
    super::update_announcement(ctx, data, picker.session.id).await?;
    super::maybe_decide_early(ctx, data, picker.session.id).await
}

async fn on_add_note(
    ctx: &serenity::Context,
    c: &serenity::ComponentInteraction,
    key: u64,
) -> Result<(), Error> {
    let Some(picker) = take_picker(key, c.user.id.get()) else {
        return picker_expired(ctx, c).await;
    };
    let mut input = serenity::CreateInputText::new(
        serenity::InputTextStyle::Paragraph,
        "Anything the organizer should know?",
        "note",
    )
    .required(false)
    .max_length(300)
    .placeholder("e.g. \"Saturday works but only if we wrap by 6\"");
    if let Some(note) = &picker.note {
        input = input.value(note);
    }
    let modal =
        serenity::CreateModal::new(format!("{PREFIX}pnote:{key}"), "Note for the organizer")
            .components(vec![serenity::CreateActionRow::InputText(input)]);
    c.create_response(ctx, serenity::CreateInteractionResponse::Modal(modal))
        .await?;
    Ok(())
}

pub async fn handle_modal(
    ctx: &serenity::Context,
    m: &serenity::ModalInteraction,
) -> Result<(), Error> {
    let Some(key) = m
        .data
        .custom_id
        .strip_prefix(PREFIX)
        .and_then(|id| id.strip_prefix("pnote:"))
    else {
        return Ok(());
    };
    let key: u64 = key.parse()?;
    let Some(mut picker) = take_picker(key, m.user.id.get()) else {
        m.create_response(
            ctx,
            serenity::CreateInteractionResponse::Message(
                message("This picker expired. Click **Set availability** again.").ephemeral(true),
            ),
        )
        .await?;
        return Ok(());
    };

    let value = m
        .data
        .components
        .iter()
        .flat_map(|row| &row.components)
        .find_map(|c| match c {
            serenity::ActionRowComponent::InputText(t) if t.custom_id == "note" => t.value.clone(),
            _ => None,
        })
        .unwrap_or_default();
    let value = value.trim();
    picker.note = (!value.is_empty()).then(|| value.to_string());
    let suffix = if picker.note.is_some() {
        " *(note attached)*"
    } else {
        ""
    };
    let components = picker.components(key);
    store_picker(key, picker);

    let update = serenity::CreateInteractionResponse::UpdateMessage(
        message(format!("{}{suffix}", Picker::instructions())).components(components),
    );
    if let Err(e) = m.create_response(ctx, update).await {
        tracing::debug!("note modal edit failed ({e}), acknowledging instead");
        m.create_response(ctx, serenity::CreateInteractionResponse::Acknowledge)
            .await?;
    }
    Ok(())
}

/// The organizer DM only acts while the session waits for them.
async fn pending_session(
    ctx: &serenity::Context,
    data: &Data,
    c: &serenity::ComponentInteraction,
    session_id: i32,
) -> Result<Option<DraftSession>, Error> {
    match db::get_session(&data.pool, session_id).await? {
        Some(s) if s.status == "needs_organizer" => Ok(Some(s)),
        _ => {
            respond_ephemeral(ctx, c, "This session was already resolved.").await?;
            Ok(None)
        }
    }
}

async fn resolve(
    ctx: &serenity::Context,
    data: &Data,
    c: &serenity::ComponentInteraction,
    session_id: i32,
    day_iso: &str,
    hour: i32,
) -> Result<(), Error> {
    let Some(session) = pending_session(ctx, data, c, session_id).await? else {
        return Ok(());
    };
    let day = NaiveDate::parse_from_str(day_iso, "%Y-%m-%d")?;
    update_closing(
        ctx,
        c,
        format!(
            "Locked in **{} {}** — announcing it now.",
            fmt_day(day),
            fmt_hour(hour)
        ),
    )
    .await?;
    super::finalize(ctx, data, &session, day, hour, false).await
}

async fn on_cancel_week(
    ctx: &serenity::Context,
    data: &Data,
    c: &serenity::ComponentInteraction,
    session_id: i32,
) -> Result<(), Error> {
    let Some(session) = pending_session(ctx, data, c, session_id).await? else {
        return Ok(());
    };
    update_closing(
        ctx,
        c,
        "Cancelled — I'll let the channel know there's no draft this week.",
    )
    .await?;
    super::cancel_session(ctx, data, &session, true).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDateTime;

    fn session() -> DraftSession {
        DraftSession {
            id: 7,
            guild_id: 1,
            channel_id: 2,
            announcement_message_id: None,
            organizer_id: 4,
            role_id: 5,
            name: "Draft".into(),
            candidate_days: vec![
                NaiveDate::from_ymd_opt(2026, 7, 17).unwrap(),
                NaiveDate::from_ymd_opt(2026, 7, 18).unwrap(),
                NaiveDate::from_ymd_opt(2026, 7, 19).unwrap(),
            ],
            hour_start: 12,
            hour_end: 22,
            deadline: NaiveDateTime::default(),
            status: "collecting".into(),
            reminder_stage: 0,
            day_of_reminder_sent: false,
            picked_slot: None,
            created_at: NaiveDateTime::default(),
        }
    }

    #[test]
    fn picker_summary_matches_python() {
        let mut p = Picker::new(1, session(), None);
        assert_eq!(p.summary(), "no days selected");
        p.selections
            .insert("2026-07-17".into(), (12..=22).collect());
        p.selections.insert("2026-07-18".into(), vec![]);
        p.selections.insert("2026-07-19".into(), vec![20, 21, 22]);
        assert_eq!(
            p.summary(),
            "**Fri Jul 17**: Anytime\n**Sun Jul 19**: Anytime after 8 PM"
        );
    }

    #[test]
    fn picker_prefills_from_existing_response() {
        let mut avail = Availability::new();
        avail.insert("2026-07-17".into(), vec![20, 21, 22]);
        let existing = db::DraftResponse {
            id: 1,
            session_id: 7,
            user_id: 1,
            is_out: false,
            availability: avail.clone(),
            note: Some("hi".into()),
            updated_at: NaiveDateTime::default(),
        };
        let p = Picker::new(1, session(), Some(existing.clone()));
        assert_eq!(p.selections, avail);
        assert_eq!(p.note.as_deref(), Some("hi"));

        let out = db::DraftResponse {
            is_out: true,
            ..existing
        };
        let p = Picker::new(1, session(), Some(out));
        assert!(p.selections.is_empty());
        assert_eq!(p.note, None);
    }

    #[test]
    fn picker_layout() {
        let p = Picker::new(1, session(), None);
        assert_eq!(p.components(99).len(), 4, "3 day selects + button row");
        assert_eq!(organizer_components(7, vec![], None).len(), 1);
        assert_eq!(
            organizer_components(
                7,
                vec![("a".into(), "b".into())],
                Some(&("2026-07-17".into(), 20))
            )
            .len(),
            2
        );
    }

    #[test]
    fn picker_store_expires_and_checks_owner() {
        let key = 424242;
        store_picker(key, Picker::new(1, session(), None));
        assert!(
            take_picker(key, 2).is_none(),
            "other users can't drive someone's picker"
        );
        assert!(take_picker(key, 1).is_some());
        let mut expired = Picker::new(1, session(), None);
        expired.expires_at = Instant::now() - Duration::from_secs(1);
        store_picker(key, expired);
        assert!(take_picker(key, 1).is_none());
        prune_expired_pickers();
        assert!(!PICKERS.lock().unwrap().contains_key(&key));
    }
}
