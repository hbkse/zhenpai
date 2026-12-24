//! What `/stats` reads from the activity tables.

use chrono::{DateTime, Utc};
use poise::serenity_prelude as serenity;
use serenity::{GuildId, UserId};
use sqlx::PgPool;

use super::id;

/// Which rows a statistic is about.
#[derive(Debug, Clone)]
pub struct Filter {
    pub guild_id: GuildId,
    /// Everyone if `None`.
    pub user_id: Option<UserId>,
    /// Every channel if `None`, including ones that are private or deleted.
    pub channels: Option<Vec<i64>>,
    pub since: DateTime<Utc>,
}

pub async fn messages_by_hour(
    pool: &PgPool,
    filter: &Filter,
) -> sqlx::Result<Vec<(DateTime<Utc>, i64)>> {
    let rows = sqlx::query!(
        r#"SELECT date_trunc('hour', sent_at, 'UTC') AS "hour!", COUNT(*) AS "count!"
         FROM activity_messages
         WHERE guild_id = $1 AND ($2::bigint IS NULL OR user_id = $2)
             AND ($3::bigint[] IS NULL OR channel_id = ANY($3)) AND sent_at >= $4
         GROUP BY 1"#,
        id(filter.guild_id),
        filter.user_id.map(id),
        filter.channels.as_deref(),
        filter.since
    )
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(|r| (r.hour, r.count)).collect())
}

/// Message counts by channel, highest first, with the time of the first one.
pub async fn messages_by_channel(
    pool: &PgPool,
    filter: &Filter,
) -> sqlx::Result<Vec<(i64, i64, DateTime<Utc>)>> {
    let rows = sqlx::query!(
        r#"SELECT channel_id, COUNT(*) AS "count!", MIN(sent_at) AS "first!"
         FROM activity_messages
         WHERE guild_id = $1 AND ($2::bigint IS NULL OR user_id = $2)
             AND ($3::bigint[] IS NULL OR channel_id = ANY($3)) AND sent_at >= $4
         GROUP BY channel_id ORDER BY 2 DESC, channel_id"#,
        id(filter.guild_id),
        filter.user_id.map(id),
        filter.channels.as_deref(),
        filter.since
    )
    .fetch_all(pool)
    .await?;
    let rows = rows.into_iter().map(|r| (r.channel_id, r.count, r.first));
    Ok(rows.collect())
}

/// The members with the most messages, highest first.
pub async fn messages_by_member(
    pool: &PgPool,
    filter: &Filter,
    limit: i64,
) -> sqlx::Result<Vec<(i64, i64)>> {
    let rows = sqlx::query!(
        r#"SELECT user_id, COUNT(*) AS "count!" FROM activity_messages
         WHERE guild_id = $1 AND ($2::bigint[] IS NULL OR channel_id = ANY($2))
             AND sent_at >= $3
         GROUP BY user_id ORDER BY 2 DESC, user_id LIMIT $4"#,
        id(filter.guild_id),
        filter.channels.as_deref(),
        filter.since,
        limit
    )
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(|r| (r.user_id, r.count)).collect())
}

/// A stay in voice, without the part from before `Filter::since`.
#[derive(Debug, Clone, PartialEq)]
pub struct Stay {
    pub user_id: i64,
    pub channel_id: i64,
    pub started_at: DateTime<Utc>,
    pub ended_at: DateTime<Utc>,
}

pub async fn stays(pool: &PgPool, filter: &Filter) -> sqlx::Result<Vec<Stay>> {
    sqlx::query_as!(
        Stay,
        r#"SELECT user_id, channel_id, GREATEST(started_at, $4) AS "started_at!", ended_at
         FROM activity_voice_sessions
         WHERE guild_id = $1 AND ($2::bigint IS NULL OR user_id = $2)
             AND ($3::bigint[] IS NULL OR channel_id = ANY($3)) AND ended_at > $4
         ORDER BY 3, user_id"#,
        id(filter.guild_id),
        filter.user_id.map(id),
        filter.channels.as_deref(),
        filter.since
    )
    .fetch_all(pool)
    .await
}

pub async fn is_opted_out(pool: &PgPool, user_id: UserId) -> sqlx::Result<bool> {
    sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM activity_opt_outs
         WHERE user_id = $1 AND opted_in_at IS NULL) AS "out!""#,
        id(user_id)
    )
    .fetch_one(pool)
    .await
}

#[cfg(test)]
mod tests {
    use chrono::{TimeDelta, TimeZone};

    use super::*;

    /// `minutes` after an arbitrary start.
    fn t(minutes: i64) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 24, 0, 0, 0).unwrap() + TimeDelta::minutes(minutes)
    }

    fn everything() -> Filter {
        Filter {
            guild_id: GuildId::new(1),
            user_id: None,
            channels: None,
            since: t(0),
        }
    }

    #[sqlx::test]
    async fn counts_only_what_the_filter_allows(pool: PgPool) -> sqlx::Result<()> {
        // (guild, channel, user, minutes)
        let rows = [
            (1, 31, 11, -5),
            (1, 31, 11, 5),
            (1, 31, 11, 50),
            (1, 31, 12, 70),
            (1, 32, 11, 75),
            (2, 41, 11, 80),
        ];
        for (n, (guild, channel, user, minutes)) in rows.into_iter().enumerate() {
            sqlx::query("INSERT INTO activity_messages VALUES ($1, $2, $3, NULL, $4, $5)")
                .bind(n as i64)
                .bind(guild)
                .bind(channel)
                .bind(user)
                .bind(t(minutes))
                .execute(&pool)
                .await?;
        }

        let all = everything();
        let mut by_hour = messages_by_hour(&pool, &all).await?;
        by_hour.sort();
        assert_eq!(by_hour, [(t(0), 2), (t(60), 2)]);
        assert_eq!(
            messages_by_channel(&pool, &all).await?,
            [(31, 3, t(5)), (32, 1, t(75))]
        );
        assert_eq!(
            messages_by_member(&pool, &all, 9).await?,
            [(11, 3), (12, 1)]
        );
        assert_eq!(messages_by_member(&pool, &all, 1).await?, [(11, 3)]);

        let public = Filter {
            channels: Some(vec![31]),
            ..all.clone()
        };
        assert_eq!(messages_by_channel(&pool, &public).await?, [(31, 3, t(5))]);
        assert_eq!(messages_by_hour(&pool, &public).await?.len(), 2);
        assert_eq!(
            messages_by_member(&pool, &public, 9).await?,
            [(11, 2), (12, 1)]
        );

        // No public channels is not the same as no limit.
        let none = Filter {
            channels: Some(vec![]),
            ..all.clone()
        };
        assert_eq!(messages_by_hour(&pool, &none).await?, []);

        let ann = Filter {
            user_id: Some(UserId::new(11)),
            ..public
        };
        assert_eq!(messages_by_hour(&pool, &ann).await?, [(t(0), 2)]);
        Ok(())
    }

    #[sqlx::test]
    async fn cuts_stays_at_the_start_of_the_period(pool: PgPool) -> sqlx::Result<()> {
        // (channel, user, from, to)
        for (channel, user, from, to) in [(21, 11, -60, -10), (21, 11, -5, 30), (22, 12, 10, 20)] {
            sqlx::query(
                "INSERT INTO activity_voice_sessions (guild_id, channel_id, user_id, started_at,
                     ended_at, ongoing, started_exact, ended_exact, source)
                 VALUES (1, $1, $2, $3, $4, false, true, true, 'live')",
            )
            .bind(channel)
            .bind(user)
            .bind(t(from))
            .bind(t(to))
            .execute(&pool)
            .await?;
        }
        let stay = |channel_id, user_id, from, to| Stay {
            user_id,
            channel_id,
            started_at: t(from),
            ended_at: t(to),
        };
        let all = stays(&pool, &everything()).await?;
        assert_eq!(all, [stay(21, 11, 0, 30), stay(22, 12, 10, 20)]);
        let public = Filter {
            channels: Some(vec![22]),
            ..everything()
        };
        assert_eq!(stays(&pool, &public).await?, [stay(22, 12, 10, 20)]);
        Ok(())
    }

    #[sqlx::test]
    async fn knows_who_opted_out(pool: PgPool) -> sqlx::Result<()> {
        let ann = UserId::new(11);
        assert!(!is_opted_out(&pool, ann).await?);
        super::super::opt_out(&pool, 11, t(0)).await?;
        assert!(is_opted_out(&pool, ann).await?);
        super::super::opt_in(&pool, 11, t(1)).await?;
        assert!(!is_opted_out(&pool, ann).await?);
        Ok(())
    }
}
