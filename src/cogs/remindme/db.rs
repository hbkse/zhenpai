//! The `remindme` table.

use chrono::NaiveDateTime;
use sqlx::PgPool;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReminderType {
    Private,
    Public,
    Mention,
}

impl ReminderType {
    pub fn as_db(self) -> &'static str {
        match self {
            Self::Private => "private",
            Self::Public => "public",
            Self::Mention => "mention",
        }
    }

    pub fn from_db(value: &str) -> Option<Self> {
        match value {
            "private" => Some(Self::Private),
            "public" => Some(Self::Public),
            "mention" => Some(Self::Mention),
            _ => None,
        }
    }
}

#[derive(Debug)]
pub struct Reminder {
    pub id: i32,
    pub user_id: i64,
    pub channel_id: Option<i64>,
    pub content: String,
    pub reminder_type: String,
}

/// Due, unsent, undeleted reminders, oldest first.
pub async fn get_active_reminders(pool: &PgPool, limit: i64) -> sqlx::Result<Vec<Reminder>> {
    sqlx::query_as!(
        Reminder,
        r#"SELECT id, user_id, channel_id, content, reminder_type
           FROM remindme
           WHERE remind_time <= NOW() AND deleted_on IS NULL AND sent_on IS NULL
           ORDER BY remind_time ASC
           LIMIT $1"#,
        limit
    )
    .fetch_all(pool)
    .await
}

pub async fn mark_reminder_sent(pool: &PgPool, reminder_id: i32) -> sqlx::Result<bool> {
    let result = sqlx::query!(
        "UPDATE remindme SET sent_on = NOW() WHERE id = $1",
        reminder_id
    )
    .execute(pool)
    .await?;
    Ok(result.rows_affected() == 1)
}

/// Stop trying to send a reminder that can never be delivered. It is marked
/// deleted, not sent, so the table shows which ones never arrived.
pub async fn abandon_reminder(pool: &PgPool, reminder_id: i32) -> sqlx::Result<bool> {
    let result = sqlx::query!(
        "UPDATE remindme SET deleted_on = NOW() WHERE id = $1",
        reminder_id
    )
    .execute(pool)
    .await?;
    Ok(result.rows_affected() == 1)
}

/// `guild_id` is `None` for reminders created in a DM.
pub async fn add_reminder(
    pool: &PgPool,
    user_id: i64,
    guild_id: Option<i64>,
    channel_id: i64,
    remind_time: NaiveDateTime,
    content: &str,
    reminder_type: ReminderType,
) -> sqlx::Result<bool> {
    let result = sqlx::query!(
        "INSERT INTO remindme (user_id, guild_id, channel_id, remind_time, content, reminder_type)
         VALUES ($1, $2, $3, $4, $5, $6)",
        user_id,
        guild_id,
        channel_id,
        remind_time,
        content,
        reminder_type.as_db()
    )
    .execute(pool)
    .await?;
    Ok(result.rows_affected() == 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration, Utc};

    #[sqlx::test]
    async fn due_reminders_are_returned_oldest_first_and_can_be_marked_sent(pool: PgPool) {
        let now = Utc::now().naive_utc();
        add_reminder(
            &pool,
            1,
            Some(10),
            100,
            now - Duration::minutes(1),
            "newer",
            ReminderType::Public,
        )
        .await
        .unwrap();
        add_reminder(
            &pool,
            1,
            Some(10),
            100,
            now - Duration::minutes(5),
            "older",
            ReminderType::Private,
        )
        .await
        .unwrap();
        add_reminder(
            &pool,
            1,
            Some(10),
            100,
            now + Duration::hours(1),
            "future",
            ReminderType::Mention,
        )
        .await
        .unwrap();

        let due = get_active_reminders(&pool, 5).await.unwrap();
        assert_eq!(
            due.iter().map(|r| r.content.as_str()).collect::<Vec<_>>(),
            ["older", "newer"]
        );
        assert_eq!(due[0].reminder_type, "private");
        assert_eq!(due[0].channel_id, Some(100));

        assert!(mark_reminder_sent(&pool, due[0].id).await.unwrap());
        let due = get_active_reminders(&pool, 5).await.unwrap();
        assert_eq!(
            due.iter().map(|r| r.content.as_str()).collect::<Vec<_>>(),
            ["newer"]
        );
        assert!(!mark_reminder_sent(&pool, 999_999).await.unwrap());
    }

    #[sqlx::test]
    async fn limit_caps_each_batch(pool: PgPool) {
        let past = Utc::now().naive_utc() - Duration::minutes(1);
        for i in 0..7 {
            add_reminder(
                &pool,
                1,
                Some(10),
                100,
                past,
                &format!("r{i}"),
                ReminderType::Public,
            )
            .await
            .unwrap();
        }
        assert_eq!(get_active_reminders(&pool, 5).await.unwrap().len(), 5);
    }

    #[sqlx::test]
    async fn abandoned_reminders_make_room_for_the_rest(pool: PgPool) {
        let now = Utc::now().naive_utc();
        for i in 0..5 {
            let when = now - Duration::hours(1);
            add_reminder(
                &pool,
                1,
                Some(10),
                100,
                when,
                &format!("stuck {i}"),
                ReminderType::Public,
            )
            .await
            .unwrap();
        }
        let when = now - Duration::minutes(1);
        add_reminder(&pool, 1, Some(10), 100, when, "good", ReminderType::Public)
            .await
            .unwrap();

        for reminder in get_active_reminders(&pool, 5).await.unwrap() {
            assert!(abandon_reminder(&pool, reminder.id).await.unwrap());
        }
        let due = get_active_reminders(&pool, 5).await.unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].content, "good");

        let unsent = sqlx::query!("SELECT id FROM remindme WHERE sent_on IS NULL")
            .fetch_all(&pool)
            .await
            .unwrap();
        assert_eq!(unsent.len(), 6, "abandoned reminders are not marked sent");
    }

    #[sqlx::test]
    async fn new_reminders_default_columns(pool: PgPool) {
        let when = Utc::now().naive_utc();
        add_reminder(&pool, 7, Some(8), 9, when, "x", ReminderType::Mention)
            .await
            .unwrap();
        let row = sqlx::query!(
            "SELECT guild_id, created_on, sent_on, deleted_on, reminder_type FROM remindme"
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(row.guild_id, Some(8));
        assert!(row.created_on.is_some());
        assert!(row.sent_on.is_none() && row.deleted_on.is_none());
        assert_eq!(row.reminder_type, "mention");
    }
}
