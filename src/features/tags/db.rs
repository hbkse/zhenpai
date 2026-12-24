use chrono::{DateTime, Utc};
use sqlx::PgPool;

use super::store::StoredFile;

#[derive(Debug, Clone)]
pub struct Tag {
    pub id: i32,
    pub user_id: i64,
    pub name: String,
    pub content: String,
    pub file_key: Option<String>,
    pub file_name: Option<String>,
    pub file_url: Option<String>,
}

impl Tag {
    /// The bot's own copy of a file that `content` links to. A copy of a link that
    /// is no longer in `content` is out of date.
    pub fn file(&self) -> Option<StoredFile> {
        let url = self.file_url.clone()?;
        self.content.contains(&url).then_some(StoredFile {
            key: self.file_key.clone()?,
            name: self.file_name.clone()?,
            url,
        })
    }
}

/// A tag and how much it has been used, for the tag list.
#[derive(Debug, Clone)]
pub struct Listed {
    pub tag: Tag,
    pub uses: i64,
    pub last_used: Option<DateTime<Utc>>,
}

pub async fn get_tag(pool: &PgPool, name: &str) -> sqlx::Result<Option<Tag>> {
    sqlx::query_as!(
        Tag,
        "SELECT id, user_id, tag AS name, content, file_key, file_name, file_url
         FROM tags WHERE tag = $1",
        name
    )
    .fetch_optional(pool)
    .await
}

pub async fn names(pool: &PgPool) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar!("SELECT tag FROM tags ORDER BY tag")
        .fetch_all(pool)
        .await
}

pub async fn list(pool: &PgPool) -> sqlx::Result<Vec<Listed>> {
    let rows = sqlx::query!(
        r#"SELECT t.id, t.user_id, t.tag, t.content, t.file_key, t.file_name, t.file_url,
                  count(u.id) AS "uses!", max(u.used_at) AS last_used
           FROM tags t LEFT JOIN tag_uses u ON u.tag_id = t.id
           GROUP BY t.id"#
    )
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| Listed {
            tag: Tag {
                id: r.id,
                user_id: r.user_id,
                name: r.tag,
                content: r.content,
                file_key: r.file_key,
                file_name: r.file_name,
                file_url: r.file_url,
            },
            uses: r.uses,
            last_used: r.last_used,
        })
        .collect())
}

pub async fn create_tag(
    pool: &PgPool,
    name: &str,
    content: &str,
    file: Option<&StoredFile>,
    guild_id: i64,
    user_id: i64,
) -> sqlx::Result<()> {
    sqlx::query!(
        "INSERT INTO tags (tag, content, guild_id, user_id, file_key, file_name, file_url)
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
        name,
        content,
        guild_id,
        user_id,
        file.map(|f| f.key.as_str()),
        file.map(|f| f.name.as_str()),
        file.map(|f| f.url.as_str()),
    )
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn update_tag(
    pool: &PgPool,
    name: &str,
    content: &str,
    file: Option<&StoredFile>,
    user_id: i64,
) -> sqlx::Result<u64> {
    let res = sqlx::query!(
        "UPDATE tags SET content = $2, user_id = $3, file_key = $4, file_name = $5, file_url = $6
         WHERE tag = $1",
        name,
        content,
        user_id,
        file.map(|f| f.key.as_str()),
        file.map(|f| f.name.as_str()),
        file.map(|f| f.url.as_str()),
    )
    .execute(pool)
    .await?;
    Ok(res.rows_affected())
}

/// Returns false if there was no such tag.
pub async fn delete_tag(pool: &PgPool, name: &str) -> sqlx::Result<bool> {
    let res = sqlx::query!("DELETE FROM tags WHERE tag = $1", name)
        .execute(pool)
        .await?;
    Ok(res.rows_affected() > 0)
}

pub async fn record_use(pool: &PgPool, tag_id: i32) -> sqlx::Result<()> {
    sqlx::query!("INSERT INTO tag_uses (tag_id) VALUES ($1)", tag_id)
        .execute(pool)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[sqlx::test]
    async fn roundtrip(pool: PgPool) -> sqlx::Result<()> {
        assert!(get_tag(&pool, "hello").await?.is_none());
        create_tag(&pool, "hello", "world", None, 1, 2).await?;
        // Lookup is global: a tag saved in guild 1 is found from anywhere.
        let t = get_tag(&pool, "hello").await?.unwrap();
        assert_eq!((t.content.as_str(), t.user_id), ("world", 2));
        assert_eq!(names(&pool).await?, ["hello"]);

        assert_eq!(update_tag(&pool, "hello", "there", None, 3).await?, 1);
        let t = get_tag(&pool, "hello").await?.unwrap();
        assert_eq!((t.content.as_str(), t.user_id), ("there", 3));

        // (guild_id, tag) is unique.
        assert!(create_tag(&pool, "hello", "dup", None, 1, 2).await.is_err());

        assert!(delete_tag(&pool, "hello").await?);
        assert!(!delete_tag(&pool, "hello").await?);
        assert!(get_tag(&pool, "hello").await?.is_none());
        Ok(())
    }

    #[sqlx::test]
    async fn keeps_the_file_until_the_link_changes(pool: PgPool) -> sqlx::Result<()> {
        let file = StoredFile {
            key: "abc.png".into(),
            name: "cat.png".into(),
            url: "https://cdn.discordapp.com/attachments/1/2/cat.png".into(),
        };
        create_tag(&pool, "cat", &file.url, Some(&file), 1, 2).await?;
        assert_eq!(get_tag(&pool, "cat").await?.unwrap().file(), Some(file));

        // The version of the bot before files existed only changes `content`.
        sqlx::query("UPDATE tags SET content = 'meow' WHERE tag = 'cat'")
            .execute(&pool)
            .await?;
        assert_eq!(get_tag(&pool, "cat").await?.unwrap().file(), None);

        update_tag(&pool, "cat", "meow", None, 2).await?;
        assert_eq!(get_tag(&pool, "cat").await?.unwrap().file_key, None);
        Ok(())
    }

    #[sqlx::test]
    async fn counts_uses(pool: PgPool) -> sqlx::Result<()> {
        create_tag(&pool, "a", "1", None, 1, 2).await?;
        create_tag(&pool, "b", "2", None, 1, 2).await?;
        let a = get_tag(&pool, "a").await?.unwrap().id;
        record_use(&pool, a).await?;
        record_use(&pool, a).await?;

        let mut list = list(&pool).await?;
        list.sort_by_key(|l| l.tag.id);
        assert_eq!((list[0].uses, list[1].uses), (2, 0));
        assert!(list[0].last_used.is_some() && list[1].last_used.is_none());

        // A tag's uses don't stop it from being deleted.
        assert!(delete_tag(&pool, "a").await?);
        Ok(())
    }

    /// The migration must not touch what is already saved.
    #[sqlx::test(migrations = false)]
    async fn migration_keeps_existing_tags(pool: PgPool) -> sqlx::Result<()> {
        let mut conn = pool.acquire().await?;
        for m in crate::MIGRATOR.iter().filter(|m| m.version < 4) {
            sqlx::raw_sql(m.sql.clone()).execute(&mut *conn).await?;
        }
        sqlx::query(
            "INSERT INTO tags (id, guild_id, user_id, tag, content) VALUES (7, 1, 2, 'old', 'x')",
        )
        .execute(&mut *conn)
        .await?;
        for m in crate::MIGRATOR.iter().filter(|m| m.version == 4) {
            sqlx::raw_sql(m.sql.clone()).execute(&mut *conn).await?;
        }
        let row: (i32, i64, i64, String, String, Option<DateTime<Utc>>) =
            sqlx::query_as("SELECT id, guild_id, user_id, tag, content, created_at FROM tags")
                .fetch_one(&mut *conn)
                .await?;
        assert_eq!(row, (7, 1, 2, "old".into(), "x".into(), None));
        Ok(())
    }
}
