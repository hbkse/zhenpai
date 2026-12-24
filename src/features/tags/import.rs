//! One-off: give the tags saved before the bucket existed their copies.
//!
//! The files and a list of them, `import.json`, were uploaded to the bucket by hand. The
//! database is only reachable from Railway, so the bot links them itself when it starts.
//! Delete this module once that has happened.

use serde::Deserialize;
use sqlx::PgPool;

use super::store;
use crate::bot::{Data, Error};

#[derive(Debug, Deserialize)]
struct Item {
    tag_id: i32,
    /// The tag's content when the file was saved.
    content: String,
    key: String,
    name: String,
    url: String,
}

pub async fn run(data: &Data) {
    match try_run(data).await {
        Ok(Some((linked, total))) => {
            tracing::info!("tag import: linked {linked} of {total} files to their tags")
        }
        Ok(None) => {}
        // Expected once import.json is gone.
        Err(e) => tracing::warn!("tag import skipped: {e}"),
    }
}

async fn try_run(data: &Data) -> Result<Option<(u64, usize)>, Error> {
    let Some(store) = store(data)? else {
        return Ok(None);
    };
    let items: Vec<Item> = serde_json::from_slice(&store.get("import.json").await?)?;
    Ok(Some((link(&data.pool, &items).await?, items.len())))
}

/// Only fills in empty file columns, and only while the tag still has the content that the
/// file was saved from. Returns how many tags got a file, so a second run returns 0.
async fn link(pool: &PgPool, items: &[Item]) -> sqlx::Result<u64> {
    let mut linked = 0;
    let mut tx = pool.begin().await?;
    for item in items {
        linked += sqlx::query!(
            "UPDATE tags SET file_key = $2, file_name = $3, file_url = $4
             WHERE id = $1 AND content = $5 AND file_key IS NULL",
            item.tag_id,
            item.key,
            item.name,
            item.url,
            item.content,
        )
        .execute(&mut *tx)
        .await?
        .rows_affected();
    }
    tx.commit().await?;
    Ok(linked)
}

#[cfg(test)]
mod tests {
    use super::super::db;
    use super::*;

    #[sqlx::test]
    async fn links_only_unchanged_tags_without_a_file(pool: PgPool) -> sqlx::Result<()> {
        for (name, content) in [
            ("cat", "https://a/cat.png"),
            ("edited", "new"),
            ("dead", "x"),
        ] {
            db::create_tag(&pool, name, content, None, 1, 2).await?;
        }
        let mut items = Vec::new();
        for (name, content) in [
            ("cat", "https://a/cat.png"),
            ("edited", "https://a/old.png"),
        ] {
            items.push(Item {
                tag_id: db::get_tag(&pool, name).await?.unwrap().id,
                content: content.into(),
                key: "abc.png".into(),
                name: "cat.png".into(),
                url: content.into(),
            });
        }
        assert_eq!(link(&pool, &items).await?, 1);
        assert_eq!(link(&pool, &items).await?, 0);

        let cat = db::get_tag(&pool, "cat").await?.unwrap();
        assert_eq!(cat.content, "https://a/cat.png");
        assert_eq!(cat.file().unwrap().key, "abc.png");
        for (name, content) in [("edited", "new"), ("dead", "x")] {
            let tag = db::get_tag(&pool, name).await?.unwrap();
            assert_eq!((tag.content.as_str(), tag.file()), (content, None));
        }
        assert_eq!(db::names(&pool).await?.len(), 3);
        Ok(())
    }
}
