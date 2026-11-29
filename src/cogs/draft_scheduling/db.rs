//! draft_sessions / draft_responses access (port of db.py).

use std::collections::BTreeMap;

use chrono::{NaiveDate, NaiveDateTime};
use sqlx::PgPool;

/// `{"2026-07-17": [18, 19], ...}`: day ISO -> start hours.
pub type Availability = BTreeMap<String, Vec<i32>>;

#[derive(Debug, Clone, PartialEq)]
pub struct DraftSession {
    pub id: i32,
    pub guild_id: i64,
    pub channel_id: i64,
    pub announcement_message_id: Option<i64>,
    pub organizer_id: i64,
    pub role_id: i64,
    pub name: String,
    pub candidate_days: Vec<NaiveDate>,
    pub hour_start: i32,
    pub hour_end: i32,
    /// naive UTC
    pub deadline: NaiveDateTime,
    pub status: String,
    pub reminder_stage: i32,
    pub day_of_reminder_sent: bool,
    /// naive UTC
    pub picked_slot: Option<NaiveDateTime>,
    pub created_at: NaiveDateTime,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DraftResponse {
    pub id: i32,
    pub session_id: i32,
    pub user_id: i64,
    pub is_out: bool,
    pub availability: Availability,
    pub note: Option<String>,
    pub updated_at: NaiveDateTime,
}

impl DraftResponse {
    pub fn hours_for(&self, day_iso: &str) -> &[i32] {
        self.availability
            .get(day_iso)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }
}

pub fn parse_candidate_days(raw: &str) -> Vec<NaiveDate> {
    raw.split(',')
        .filter(|s| !s.is_empty())
        .filter_map(|s| match NaiveDate::parse_from_str(s, "%Y-%m-%d") {
            Ok(d) => Some(d),
            Err(e) => {
                tracing::warn!("bad candidate day {s:?} in draft session: {e}");
                None
            }
        })
        .collect()
}

pub fn format_candidate_days(days: &[NaiveDate]) -> String {
    days.iter()
        .map(|d| d.format("%Y-%m-%d").to_string())
        .collect::<Vec<_>>()
        .join(",")
}

pub fn parse_availability(raw: &str) -> Availability {
    if raw.is_empty() {
        return Availability::new();
    }
    serde_json::from_str(raw).unwrap_or_else(|e| {
        tracing::warn!("bad availability JSON {raw:?}: {e}");
        Availability::new()
    })
}

/// Serialise like Python's `json.dumps` (", " and ": " separators), so rows
/// written by the Rust bot look like the ones the Python bot wrote.
pub fn format_availability(availability: &Availability) -> String {
    let entries: Vec<String> = availability
        .iter()
        .map(|(day, hours)| {
            let hours: Vec<String> = hours.iter().map(i32::to_string).collect();
            format!(
                "{}: [{}]",
                serde_json::Value::String(day.clone()),
                hours.join(", ")
            )
        })
        .collect();
    format!("{{{}}}", entries.join(", "))
}

macro_rules! session_from_row {
    ($row:expr) => {{
        let r = $row;
        DraftSession {
            id: r.id,
            guild_id: r.guild_id,
            channel_id: r.channel_id,
            announcement_message_id: r.announcement_message_id,
            organizer_id: r.organizer_id,
            role_id: r.role_id,
            name: r.name,
            candidate_days: parse_candidate_days(&r.candidate_days),
            hour_start: r.hour_start,
            hour_end: r.hour_end,
            deadline: r.deadline,
            status: r.status,
            reminder_stage: r.reminder_stage,
            day_of_reminder_sent: r.day_of_reminder_sent,
            picked_slot: r.picked_slot,
            created_at: r.created_at,
        }
    }};
}

macro_rules! response_from_row {
    ($row:expr) => {{
        let r = $row;
        DraftResponse {
            id: r.id,
            session_id: r.session_id,
            user_id: r.user_id,
            is_out: r.is_out,
            availability: parse_availability(&r.availability),
            note: r.note,
            updated_at: r.updated_at,
        }
    }};
}

#[allow(clippy::too_many_arguments)]
pub async fn create_session(
    pool: &PgPool,
    guild_id: i64,
    channel_id: i64,
    organizer_id: i64,
    role_id: i64,
    name: &str,
    candidate_days: &[NaiveDate],
    hour_start: i32,
    hour_end: i32,
    deadline: NaiveDateTime,
) -> sqlx::Result<i32> {
    let days = format_candidate_days(candidate_days);
    sqlx::query_scalar!(
        r#"INSERT INTO draft_sessions
               (guild_id, channel_id, organizer_id, role_id, name, candidate_days, hour_start, hour_end, deadline)
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
           RETURNING id"#,
        guild_id,
        channel_id,
        organizer_id,
        role_id,
        name,
        days,
        hour_start,
        hour_end,
        deadline,
    )
    .fetch_one(pool)
    .await
}

pub async fn set_announcement_message(
    pool: &PgPool,
    session_id: i32,
    message_id: i64,
) -> sqlx::Result<()> {
    sqlx::query!(
        "UPDATE draft_sessions SET announcement_message_id = $2 WHERE id = $1",
        session_id,
        message_id
    )
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn get_session(pool: &PgPool, session_id: i32) -> sqlx::Result<Option<DraftSession>> {
    let row = sqlx::query!(
        r#"SELECT id, guild_id, channel_id, announcement_message_id, organizer_id, role_id, name,
                  candidate_days, hour_start, hour_end, deadline, status, reminder_stage,
                  day_of_reminder_sent, picked_slot, created_at
           FROM draft_sessions WHERE id = $1"#,
        session_id
    )
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|r| session_from_row!(r)))
}

pub async fn get_sessions_by_status(
    pool: &PgPool,
    statuses: &[&str],
) -> sqlx::Result<Vec<DraftSession>> {
    let statuses: Vec<String> = statuses.iter().map(|s| s.to_string()).collect();
    let rows = sqlx::query!(
        r#"SELECT id, guild_id, channel_id, announcement_message_id, organizer_id, role_id, name,
                  candidate_days, hour_start, hour_end, deadline, status, reminder_stage,
                  day_of_reminder_sent, picked_slot, created_at
           FROM draft_sessions WHERE status = ANY($1::text[]) ORDER BY id"#,
        &statuses
    )
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(|r| session_from_row!(r)).collect())
}

/// Newest first.
pub async fn get_sessions_in_channel(
    pool: &PgPool,
    guild_id: i64,
    channel_id: i64,
    statuses: &[&str],
) -> sqlx::Result<Vec<DraftSession>> {
    let statuses: Vec<String> = statuses.iter().map(|s| s.to_string()).collect();
    let rows = sqlx::query!(
        r#"SELECT id, guild_id, channel_id, announcement_message_id, organizer_id, role_id, name,
                  candidate_days, hour_start, hour_end, deadline, status, reminder_stage,
                  day_of_reminder_sent, picked_slot, created_at
           FROM draft_sessions
           WHERE guild_id = $1 AND channel_id = $2 AND status = ANY($3::text[])
           ORDER BY id DESC"#,
        guild_id,
        channel_id,
        &statuses
    )
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(|r| session_from_row!(r)).collect())
}

pub async fn set_status(pool: &PgPool, session_id: i32, status: &str) -> sqlx::Result<()> {
    sqlx::query!(
        "UPDATE draft_sessions SET status = $2 WHERE id = $1",
        session_id,
        status
    )
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn set_reminder_stage(pool: &PgPool, session_id: i32, stage: i32) -> sqlx::Result<()> {
    sqlx::query!(
        "UPDATE draft_sessions SET reminder_stage = $2 WHERE id = $1",
        session_id,
        stage
    )
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn set_picked(
    pool: &PgPool,
    session_id: i32,
    picked_slot_utc: NaiveDateTime,
) -> sqlx::Result<()> {
    sqlx::query!(
        "UPDATE draft_sessions SET status = 'decided', picked_slot = $2 WHERE id = $1",
        session_id,
        picked_slot_utc
    )
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn set_day_of_reminder_sent(pool: &PgPool, session_id: i32) -> sqlx::Result<()> {
    sqlx::query!(
        "UPDATE draft_sessions SET day_of_reminder_sent = TRUE WHERE id = $1",
        session_id
    )
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn get_response(
    pool: &PgPool,
    session_id: i32,
    user_id: i64,
) -> sqlx::Result<Option<DraftResponse>> {
    let row = sqlx::query!(
        r#"SELECT id, session_id, user_id, is_out, availability, note, updated_at
           FROM draft_responses WHERE session_id = $1 AND user_id = $2"#,
        session_id,
        user_id
    )
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|r| response_from_row!(r)))
}

/// Oldest update first.
pub async fn get_responses(pool: &PgPool, session_id: i32) -> sqlx::Result<Vec<DraftResponse>> {
    let rows = sqlx::query!(
        r#"SELECT id, session_id, user_id, is_out, availability, note, updated_at
           FROM draft_responses WHERE session_id = $1 ORDER BY updated_at"#,
        session_id
    )
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(|r| response_from_row!(r)).collect())
}

pub async fn upsert_availability(
    pool: &PgPool,
    session_id: i32,
    user_id: i64,
    availability: &Availability,
    note: Option<&str>,
) -> sqlx::Result<()> {
    let json = format_availability(availability);
    sqlx::query!(
        r#"INSERT INTO draft_responses (session_id, user_id, is_out, availability, note, updated_at)
           VALUES ($1, $2, FALSE, $3, $4, NOW())
           ON CONFLICT (session_id, user_id) DO UPDATE
           SET is_out = FALSE, availability = $3, note = $4, updated_at = NOW()"#,
        session_id,
        user_id,
        json,
        note
    )
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn upsert_out(pool: &PgPool, session_id: i32, user_id: i64) -> sqlx::Result<()> {
    sqlx::query!(
        r#"INSERT INTO draft_responses (session_id, user_id, is_out, availability, updated_at)
           VALUES ($1, $2, TRUE, '{}', NOW())
           ON CONFLICT (session_id, user_id) DO UPDATE
           SET is_out = TRUE, availability = '{}', updated_at = NOW()"#,
        session_id,
        user_id
    )
    .execute(pool)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, m, d).unwrap()
    }

    #[test]
    fn availability_json_matches_python() {
        let mut a = Availability::new();
        a.insert("2026-07-17".into(), vec![18, 19]);
        a.insert("2026-07-18".into(), vec![]);
        let s = format_availability(&a);
        assert_eq!(s, r#"{"2026-07-17": [18, 19], "2026-07-18": []}"#);
        assert_eq!(parse_availability(&s), a);
        assert_eq!(format_availability(&Availability::new()), "{}");
        assert!(parse_availability("").is_empty());
        assert!(parse_availability("{}").is_empty());
    }

    #[test]
    fn candidate_days_roundtrip() {
        let days = vec![day(7, 17), day(7, 18)];
        assert_eq!(format_candidate_days(&days), "2026-07-17,2026-07-18");
        assert_eq!(parse_candidate_days("2026-07-17,2026-07-18"), days);
        assert!(parse_candidate_days("").is_empty());
    }

    async fn new_session(pool: &PgPool, channel_id: i64, name: &str) -> i32 {
        let deadline = day(7, 15).and_hms_opt(12, 0, 0).unwrap();
        create_session(
            pool,
            1,
            channel_id,
            42,
            7,
            name,
            &[day(7, 17), day(7, 18)],
            12,
            22,
            deadline,
        )
        .await
        .unwrap()
    }

    #[sqlx::test]
    async fn session_lifecycle(pool: PgPool) {
        let id = new_session(&pool, 100, "Friday Draft").await;
        let s = get_session(&pool, id).await.unwrap().unwrap();
        assert_eq!(s.name, "Friday Draft");
        assert_eq!(s.candidate_days, vec![day(7, 17), day(7, 18)]);
        assert_eq!((s.hour_start, s.hour_end), (12, 22));
        assert_eq!(s.status, "collecting");
        assert_eq!(s.reminder_stage, 0);
        assert!(!s.day_of_reminder_sent);
        assert_eq!(s.announcement_message_id, None);

        set_announcement_message(&pool, id, 555).await.unwrap();
        set_reminder_stage(&pool, id, 2).await.unwrap();
        set_status(&pool, id, "needs_organizer").await.unwrap();
        let s = get_session(&pool, id).await.unwrap().unwrap();
        assert_eq!(s.announcement_message_id, Some(555));
        assert_eq!(s.reminder_stage, 2);
        assert_eq!(s.status, "needs_organizer");

        let slot = day(7, 18).and_hms_opt(1, 0, 0).unwrap();
        set_picked(&pool, id, slot).await.unwrap();
        set_day_of_reminder_sent(&pool, id).await.unwrap();
        let s = get_session(&pool, id).await.unwrap().unwrap();
        assert_eq!(s.status, "decided");
        assert_eq!(s.picked_slot, Some(slot));
        assert!(s.day_of_reminder_sent);

        assert!(get_session(&pool, id + 1000).await.unwrap().is_none());
    }

    #[sqlx::test]
    async fn sessions_by_status_and_channel(pool: PgPool) {
        let a = new_session(&pool, 100, "A").await;
        let b = new_session(&pool, 100, "B").await;
        let c = new_session(&pool, 200, "C").await;
        set_status(&pool, b, "cancelled").await.unwrap();

        let collecting: Vec<i32> = get_sessions_by_status(&pool, &["collecting"])
            .await
            .unwrap()
            .iter()
            .map(|s| s.id)
            .collect();
        assert_eq!(collecting, vec![a, c]);

        let in_channel: Vec<i32> =
            get_sessions_in_channel(&pool, 1, 100, &["collecting", "cancelled"])
                .await
                .unwrap()
                .iter()
                .map(|s| s.id)
                .collect();
        assert_eq!(in_channel, vec![b, a], "newest first");
        assert!(
            get_sessions_in_channel(&pool, 2, 100, &["collecting"])
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[sqlx::test]
    async fn responses_upsert(pool: PgPool) {
        let id = new_session(&pool, 100, "A").await;
        let mut avail = Availability::new();
        avail.insert("2026-07-17".into(), vec![18, 19]);

        upsert_availability(&pool, id, 9, &avail, Some("late"))
            .await
            .unwrap();
        let r = get_response(&pool, id, 9).await.unwrap().unwrap();
        assert!(!r.is_out);
        assert_eq!(r.availability, avail);
        assert_eq!(r.note.as_deref(), Some("late"));
        assert_eq!(r.hours_for("2026-07-17"), &[18, 19]);
        assert!(r.hours_for("2026-07-18").is_empty());

        upsert_out(&pool, id, 9).await.unwrap();
        let r = get_response(&pool, id, 9).await.unwrap().unwrap();
        assert!(r.is_out);
        assert!(r.availability.is_empty());
        assert_eq!(
            r.note.as_deref(),
            Some("late"),
            "out keeps the old note, like Python"
        );

        upsert_availability(&pool, id, 9, &avail, None)
            .await
            .unwrap();
        upsert_out(&pool, id, 10).await.unwrap();
        let all = get_responses(&pool, id).await.unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].user_id, 9);
        assert!(!all[0].is_out);
        assert_eq!(all[0].note, None);
        assert!(all[1].is_out);
        assert!(get_response(&pool, id, 11).await.unwrap().is_none());
    }
}
