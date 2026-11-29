//! Tags: save and retrieve snippets of text. Port of cogs/tags.
//!
//! Tags are looked up globally by name (the guild is stored but not used for
//! lookup, since 2023-08-25). `!<tagname>` also works via the message listener.

use std::time::Duration;

use poise::serenity_prelude as serenity;

use crate::bot::{Command, Context, Data, Error};

pub fn commands() -> Vec<Command> {
    vec![tag(), save(), update(), delete(), taglist()]
}

pub async fn on_event(
    ctx: &serenity::Context,
    event: &serenity::FullEvent,
    data: &Data,
) -> Result<(), Error> {
    let serenity::FullEvent::Message {
        new_message: message,
    } = event
    else {
        return Ok(());
    };
    if message.author.bot {
        return Ok(());
    }
    if let Some(name) = tag_name_from_message(&message.content, PREFIX)
        && let Some(record) = db::get_tag(&data.pool, name).await?
    {
        message.channel_id.say(&ctx.http, record.content).await?;
    }
    Ok(())
}

pub async fn start(_ctx: &serenity::Context, _data: &Data) {}

const PREFIX: &str = "!";

/// The rest of the message, verbatim (discord.py's `*, content: str`). A
/// newtype instead of `String` because poise's `#[rest]` expansion emits
/// unreachable code for infallible conversions.
struct Rest(String);

impl std::str::FromStr for Rest {
    type Err = crate::util::ArgsError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(Rest(s.to_owned()))
    }
}

/// `!foo bar` -> `foo`. Mirrors `message.content.split(' ')[0][len(prefix):]`.
fn tag_name_from_message<'a>(content: &'a str, prefix: &str) -> Option<&'a str> {
    let first = content.split(' ').next()?;
    first.strip_prefix(prefix)
}

/// Get a tag by name
#[poise::command(
    discard_spare_arguments,
    prefix_command,
    slash_command,
    install_context = "Guild|User",
    interaction_context = "Guild|BotDm|PrivateChannel"
)]
async fn tag(ctx: Context<'_>, tag_name: String) -> Result<(), Error> {
    match db::get_tag(&ctx.data().pool, &tag_name).await? {
        Some(record) => ctx.say(record.content).await?,
        None => ctx.say(format!("Tag **{tag_name}** doesn't exist")).await?,
    };
    Ok(())
}

/// Save a tag
#[poise::command(prefix_command)]
async fn save(ctx: Context<'_>, tag_name: String, #[rest] content: Rest) -> Result<(), Error> {
    let content = content.0;
    let pool = &ctx.data().pool;
    let existing = db::get_all_tags(pool).await?;
    if existing.iter().any(|t| t.tag == tag_name) {
        ctx.say(format!(
            "Tag **{tag_name}** already exists. Use !update to change it. I did this so you dont accidentally overwrite."
        ))
        .await?;
        return Ok(());
    }
    if conflicts_with_command(&ctx.framework().options().commands, &tag_name) {
        ctx.say(format!(
            "Tag **{tag_name}** conflicts with an existing command"
        ))
        .await?;
        return Ok(());
    }

    // Like the Python bot, saving outside a guild fails (ctx.guild.id).
    let guild_id = ctx.guild_id().ok_or("save used outside a guild")?;
    db::create_tag(
        pool,
        &tag_name,
        &content,
        guild_id.get() as i64,
        ctx.author().id.get() as i64,
    )
    .await?;
    ctx.say(format!("Tag **{tag_name}** created.")).await?;
    Ok(())
}

/// Update an existing tag
#[poise::command(prefix_command)]
async fn update(ctx: Context<'_>, tag_name: String, #[rest] content: Rest) -> Result<(), Error> {
    let content = content.0;
    let pool = &ctx.data().pool;
    let existing = db::get_all_tags(pool).await?;
    if !existing.iter().any(|t| t.tag == tag_name) {
        ctx.say(format!("Tag **{tag_name}** doesn't exist")).await?;
        return Ok(());
    }
    db::update_tag(pool, &tag_name, &content, ctx.author().id.get() as i64).await?;
    ctx.say(format!("Tag **{tag_name}** updated.")).await?;
    Ok(())
}

/// Delete a tag
#[poise::command(discard_spare_arguments, prefix_command)]
async fn delete(ctx: Context<'_>, tag_name: String) -> Result<(), Error> {
    // The Python bot checked asyncpg's status string ("DELETE 0"), which is
    // always truthy, so it always answered "deleted". Kept as-is.
    db::delete_tag(&ctx.data().pool, &tag_name).await?;
    ctx.say(format!("Tag **{tag_name}** deleted.")).await?;
    Ok(())
}

/// List all tags
#[poise::command(discard_spare_arguments, prefix_command)]
async fn taglist(ctx: Context<'_>) -> Result<(), Error> {
    let tags = db::get_all_tags(&ctx.data().pool).await?;
    // Like the Python bot, this needs a guild for the title (ctx.guild.name).
    let guild_name = ctx
        .guild()
        .map(|g| g.name.clone())
        .ok_or("taglist used outside a guild")?;
    let title = format!("Tags for {guild_name}");
    if tags.is_empty() {
        ctx.say("No tags found").await?;
    } else {
        let names: Vec<String> = tags.into_iter().map(|t| t.tag).collect();
        paginate(ctx, &names, &title).await?;
    }
    Ok(())
}

/// discord.py's `name in bot.all_commands`: top-level prefix command names and aliases.
fn conflicts_with_command(commands: &[Command], name: &str) -> bool {
    commands
        .iter()
        .filter(|c| c.prefix_action.is_some())
        .any(|c| c.name == name || c.aliases.iter().any(|a| a == name))
}

// ---------------------------------------------------------------------------
// Pagination (port of cogs/helpers/pagination.py)
// ---------------------------------------------------------------------------

const ITEMS_PER_PAGE: usize = 10;
/// discord.py View default timeout; resets on every button press.
const PAGINATOR_TIMEOUT: Duration = Duration::from_secs(180);

/// `len(items) // items_per_page + 1`, as in the Python paginator (so an exact
/// multiple of the page size gets one trailing empty page).
fn max_pages(len: usize, per_page: usize) -> usize {
    len / per_page + 1
}

fn page_slice(items: &[String], page: usize, per_page: usize) -> &[String] {
    let start = (page * per_page).min(items.len());
    let end = ((page + 1) * per_page).min(items.len());
    &items[start..end]
}

/// Which navigation buttons are visible: (prev, next). Stop is always shown.
fn visible_buttons(page: usize, max_pages: usize) -> (bool, bool) {
    (page > 0, page + 1 < max_pages)
}

fn page_embed(items: &[String], title: &str, page: usize) -> serenity::CreateEmbed {
    let pages = max_pages(items.len(), ITEMS_PER_PAGE);
    let body = page_slice(items, page, ITEMS_PER_PAGE).join("\n");
    serenity::CreateEmbed::new()
        .title(title)
        .footer(serenity::CreateEmbedFooter::new(format!(
            "Page {} of {}",
            page + 1,
            pages
        )))
        // Python used an empty field name; a zero-width space renders the same
        // and is always accepted by the API.
        .field(
            "\u{200b}",
            if body.is_empty() {
                "\u{200b}".to_string()
            } else {
                body
            },
            true,
        )
}

fn page_buttons(id: &str, page: usize, pages: usize) -> Vec<serenity::CreateActionRow> {
    let (prev, next) = visible_buttons(page, pages);
    let mut buttons = Vec::new();
    if prev {
        buttons.push(
            serenity::CreateButton::new(format!("{id}:prev"))
                .label("◀️")
                .style(serenity::ButtonStyle::Primary),
        );
    }
    if next {
        buttons.push(
            serenity::CreateButton::new(format!("{id}:next"))
                .label("▶️")
                .style(serenity::ButtonStyle::Primary),
        );
    }
    buttons.push(
        serenity::CreateButton::new(format!("{id}:stop"))
            .label("⏹️")
            .style(serenity::ButtonStyle::Primary),
    );
    vec![serenity::CreateActionRow::Buttons(buttons)]
}

async fn paginate(ctx: Context<'_>, items: &[String], title: &str) -> Result<(), Error> {
    let id = ctx.id().to_string();
    let pages = max_pages(items.len(), ITEMS_PER_PAGE);
    let mut page = 0;

    let handle = ctx
        .send(
            poise::CreateReply::default()
                .embed(page_embed(items, title, page))
                .components(page_buttons(&id, page, pages))
                .ephemeral(true),
        )
        .await?;
    let message = handle.message().await?.into_owned();

    loop {
        let press = serenity::ComponentInteractionCollector::new(ctx.serenity_context())
            .message_id(message.id)
            .filter({
                let id = id.clone();
                move |i| i.data.custom_id.starts_with(&format!("{id}:"))
            })
            .timeout(PAGINATOR_TIMEOUT)
            .await;

        let Some(press) = press else {
            // on_timeout: delete the message.
            let _ = message.delete(ctx).await;
            return Ok(());
        };

        let action = press.data.custom_id.rsplit(':').next().unwrap_or_default();
        match action {
            "prev" if page > 0 => page -= 1,
            "next" if page + 1 < pages => page += 1,
            "stop" => {
                let _ = press
                    .create_response(ctx, serenity::CreateInteractionResponse::Acknowledge)
                    .await;
                message.delete(ctx).await?;
                return Ok(());
            }
            _ => {}
        }

        press
            .create_response(
                ctx,
                serenity::CreateInteractionResponse::UpdateMessage(
                    serenity::CreateInteractionResponseMessage::new()
                        .embed(page_embed(items, title, page))
                        .components(page_buttons(&id, page, pages)),
                ),
            )
            .await?;
    }
}

// ---------------------------------------------------------------------------
// Database (port of cogs/tags/db.py)
// ---------------------------------------------------------------------------

mod db {
    use sqlx::PgPool;

    #[allow(dead_code)] // all columns are selected, like `SELECT *`
    #[derive(Debug, Clone)]
    pub struct TagRecord {
        pub id: i32,
        pub guild_id: i64,
        pub user_id: i64,
        pub tag: String,
        pub content: String,
    }

    pub async fn get_tag(pool: &PgPool, tag_name: &str) -> sqlx::Result<Option<TagRecord>> {
        sqlx::query_as!(
            TagRecord,
            "SELECT id, guild_id, user_id, tag, content FROM tags WHERE tag = $1",
            tag_name
        )
        .fetch_optional(pool)
        .await
    }

    pub async fn get_all_tags(pool: &PgPool) -> sqlx::Result<Vec<TagRecord>> {
        sqlx::query_as!(
            TagRecord,
            "SELECT id, guild_id, user_id, tag, content FROM tags"
        )
        .fetch_all(pool)
        .await
    }

    pub async fn create_tag(
        pool: &PgPool,
        tag_name: &str,
        content: &str,
        guild_id: i64,
        user_id: i64,
    ) -> sqlx::Result<()> {
        sqlx::query!(
            "INSERT INTO tags (tag, content, guild_id, user_id) VALUES ($1, $2, $3, $4)",
            tag_name,
            content,
            guild_id,
            user_id
        )
        .execute(pool)
        .await?;
        Ok(())
    }

    pub async fn update_tag(
        pool: &PgPool,
        tag_name: &str,
        content: &str,
        user_id: i64,
    ) -> sqlx::Result<u64> {
        let res = sqlx::query!(
            "UPDATE tags SET content = $2, user_id = $3 WHERE tag = $1",
            tag_name,
            content,
            user_id
        )
        .execute(pool)
        .await?;
        Ok(res.rows_affected())
    }

    pub async fn delete_tag(pool: &PgPool, tag_name: &str) -> sqlx::Result<u64> {
        let res = sqlx::query!("DELETE FROM tags WHERE tag = $1", tag_name)
            .execute(pool)
            .await?;
        Ok(res.rows_affected())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::PgPool;

    fn items(n: usize) -> Vec<String> {
        (0..n).map(|i| format!("t{i}")).collect()
    }

    #[test]
    fn tag_name_parsing() {
        assert_eq!(tag_name_from_message("!foo bar baz", "!"), Some("foo"));
        assert_eq!(tag_name_from_message("!foo", "!"), Some("foo"));
        assert_eq!(tag_name_from_message("! foo", "!"), Some(""));
        assert_eq!(tag_name_from_message("foo !bar", "!"), None);
        assert_eq!(tag_name_from_message("", "!"), None);
    }

    #[test]
    fn pagination_math_matches_python() {
        assert_eq!(max_pages(0, 10), 1);
        assert_eq!(max_pages(9, 10), 1);
        assert_eq!(max_pages(10, 10), 2); // Python quirk: trailing empty page
        assert_eq!(max_pages(25, 10), 3);

        let it = items(25);
        assert_eq!(page_slice(&it, 0, 10).len(), 10);
        assert_eq!(page_slice(&it, 2, 10), &it[20..25]);
        assert!(page_slice(&items(10), 1, 10).is_empty());
    }

    #[test]
    fn button_visibility() {
        assert_eq!(visible_buttons(0, 1), (false, false));
        assert_eq!(visible_buttons(0, 3), (false, true));
        assert_eq!(visible_buttons(1, 3), (true, true));
        assert_eq!(visible_buttons(2, 3), (true, false));
    }

    #[sqlx::test]
    async fn db_roundtrip(pool: PgPool) -> sqlx::Result<()> {
        assert!(db::get_tag(&pool, "hello").await?.is_none());
        db::create_tag(&pool, "hello", "world", 1, 2).await?;
        let t = db::get_tag(&pool, "hello").await?.unwrap();
        assert_eq!((t.content.as_str(), t.guild_id, t.user_id), ("world", 1, 2));

        // Lookup is global: a tag saved in guild 1 is found from anywhere.
        assert_eq!(db::get_all_tags(&pool).await?.len(), 1);

        assert_eq!(db::update_tag(&pool, "hello", "there", 3).await?, 1);
        let t = db::get_tag(&pool, "hello").await?.unwrap();
        assert_eq!((t.content.as_str(), t.user_id), ("there", 3));

        // (guild_id, tag) is unique.
        assert!(db::create_tag(&pool, "hello", "dup", 1, 2).await.is_err());

        assert_eq!(db::delete_tag(&pool, "hello").await?, 1);
        assert_eq!(db::delete_tag(&pool, "hello").await?, 0);
        assert!(db::get_tag(&pool, "hello").await?.is_none());
        Ok(())
    }
}
