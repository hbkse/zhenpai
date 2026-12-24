//! The tag list behind `/tags` and `!taglist`: pictures, search and sorting.

use std::time::Duration;

use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, ComponentInteractionDataKind, CreateActionRow, CreateButton, CreateEmbed,
    CreateInteractionResponse, CreateInteractionResponseMessage, CreateSelectMenu,
    CreateSelectMenuKind, CreateSelectMenuOption,
};

use super::db::{self, Listed};
use super::{Rest, Store, discord_file, store, text_without_file};
use crate::bot::{Context, Error};
use crate::util::{escape, truncate};

/// Discord allows 10 embeds in a message, and each tag is one.
const TAGS_PER_PAGE: usize = 10;
/// The list is deleted after this long without a click.
const TIMEOUT: Duration = Duration::from_secs(180);
/// Discord keeps its own copy of a thumbnail once it has shown it.
const THUMBNAIL_VALID_FOR: Duration = Duration::from_secs(24 * 60 * 60);
const SNIPPET_LEN: usize = 120;
const MAX_SEARCH_LEN: usize = 100;

/// Browse and search the saved tags. Only you see the list
#[poise::command(
    slash_command,
    install_context = "Guild|User",
    interaction_context = "Guild|BotDm|PrivateChannel"
)]
pub async fn tags(
    ctx: Context<'_>,
    #[description = "Only show tags with this in their name or text"]
    #[max_length = 100]
    search: Option<String>,
) -> Result<(), Error> {
    show(ctx, search.unwrap_or_default()).await
}

/// List all tags, or search them with !taglist <text>
#[poise::command(prefix_command, guild_only)]
pub async fn taglist(ctx: Context<'_>, #[rest] search: Option<Rest>) -> Result<(), Error> {
    show(ctx, search.map(|r| r.0).unwrap_or_default()).await
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Sort {
    MostUsed,
    Newest,
    Name,
}

impl Sort {
    const ALL: [(Self, &str, &str); 3] = [
        (Self::MostUsed, "used", "Most used"),
        (Self::Newest, "new", "Newest"),
        (Self::Name, "name", "A to Z"),
    ];

    fn from_id(id: &str) -> Option<Self> {
        Self::ALL.iter().find(|s| s.1 == id).map(|s| s.0)
    }
}

struct List {
    search: String,
    tags: Vec<Listed>,
    sort: Sort,
    page: usize,
}

impl List {
    fn new(tags: Vec<Listed>, search: &str) -> Self {
        let search = truncate(search.trim(), MAX_SEARCH_LEN);
        let wanted = search.to_lowercase();
        let mut list = Self {
            tags: tags.into_iter().filter(|t| matches(t, &wanted)).collect(),
            search,
            sort: Sort::MostUsed,
            page: 0,
        };
        list.sort_by(Sort::MostUsed);
        list
    }

    fn sort_by(&mut self, sort: Sort) {
        // Ids count up, so they give the order even for tags without a date.
        match sort {
            Sort::MostUsed => self
                .tags
                .sort_by_key(|t| (-t.uses, std::cmp::Reverse(t.last_used), -t.tag.id)),
            Sort::Newest => self.tags.sort_by_key(|t| -t.tag.id),
            Sort::Name => self
                .tags
                .sort_by_cached_key(|t| (t.tag.name.to_lowercase(), t.tag.id)),
        }
        self.sort = sort;
        self.page = 0;
    }

    fn pages(&self) -> usize {
        self.tags.len().div_ceil(TAGS_PER_PAGE).max(1)
    }

    fn turn_to(&mut self, page: usize) {
        self.page = page.min(self.pages() - 1);
    }

    fn heading(&self) -> String {
        let count = match self.tags.len() {
            1 => "1 tag".to_string(),
            n => format!("{n} tags"),
        };
        let search = match self.search.as_str() {
            "" => String::new(),
            s => format!(" matching “{}”", escape(s)),
        };
        format!(
            "**{count}**{search} · page {} of {}",
            self.page + 1,
            self.pages()
        )
    }

    fn embeds(&self, store: Option<&Store>) -> Vec<CreateEmbed> {
        self.tags
            .iter()
            .skip(self.page * TAGS_PER_PAGE)
            .take(TAGS_PER_PAGE)
            .map(|t| {
                let embed = CreateEmbed::new()
                    .title(truncate(&format!("!{}", escape(&t.tag.name)), 256))
                    .description(describe(t));
                match thumbnail(&t.tag, store) {
                    Some(url) => embed.thumbnail(url),
                    None => embed,
                }
            })
            .collect()
    }

    fn components(&self, prefix: &str) -> Vec<CreateActionRow> {
        let button = |action: &str, label: &str| {
            CreateButton::new(format!("{prefix}{action}"))
                .label(label)
                .style(ButtonStyle::Primary)
        };
        let mut buttons = Vec::new();
        if self.page > 0 {
            buttons.push(button("prev", "◀️"));
        }
        if self.page + 1 < self.pages() {
            buttons.push(button("next", "▶️"));
        }
        buttons.push(button("stop", "⏹️"));

        let options = Sort::ALL
            .iter()
            .map(|(sort, id, label)| {
                CreateSelectMenuOption::new(format!("Sort: {label}"), *id)
                    .default_selection(*sort == self.sort)
            })
            .collect();
        vec![
            CreateActionRow::Buttons(buttons),
            CreateActionRow::SelectMenu(CreateSelectMenu::new(
                format!("{prefix}sort"),
                CreateSelectMenuKind::String { options },
            )),
        ]
    }
}

/// What a tag says, without the link to its picture.
fn visible_text(tag: &db::Tag) -> String {
    match tag
        .file_url
        .clone()
        .or(discord_file(&tag.content).map(|f| f.url))
    {
        Some(url) => text_without_file(&tag.content, &url),
        None => tag.content.clone(),
    }
}

fn matches(listed: &Listed, wanted: &str) -> bool {
    listed.tag.name.to_lowercase().contains(wanted)
        || visible_text(&listed.tag).to_lowercase().contains(wanted)
}

fn describe(listed: &Listed) -> String {
    let text = visible_text(&listed.tag);
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let snippet = match reqwest::Url::parse(&text) {
        // Escaping or cutting a link would break it.
        Ok(url) if url.has_host() && text.len() <= 1000 && !text.contains([' ', ')']) => {
            format!("[{}]({text})\n", url.host_str().unwrap_or("link"))
        }
        _ if text.is_empty() => String::new(),
        _ => format!("{}\n", escape(&truncate(&text, SNIPPET_LEN))),
    };
    let uses = match (listed.uses, listed.last_used) {
        (0, _) | (_, None) => String::new(),
        (1, Some(at)) => format!(" · used once, <t:{}:R>", at.timestamp()),
        (n, Some(at)) => format!(" · used {n} times, last <t:{}:R>", at.timestamp()),
    };
    format!("{snippet}Saved by <@{}>{uses}", listed.tag.user_id)
}

/// A picture to show for the tag. Discord can't show videos here.
fn thumbnail(tag: &db::Tag, store: Option<&Store>) -> Option<String> {
    let (name, url) = match (tag.file(), store) {
        (Some(file), Some(store)) => (file.name, store.link(&file.key, THUMBNAIL_VALID_FOR)),
        _ => {
            let file = discord_file(&tag.content)?;
            (file.name, file.url)
        }
    };
    let (_, ext) = name.rsplit_once('.')?;
    let shown = ["png", "jpg", "jpeg", "gif", "webp"];
    shown
        .contains(&ext.to_ascii_lowercase().as_str())
        .then_some(url)
}

async fn show(ctx: Context<'_>, search: String) -> Result<(), Error> {
    let data = ctx.data();
    let mut list = List::new(db::list(&data.pool).await?, &search);
    if list.tags.is_empty() {
        let text = match list.search.as_str() {
            "" => "No tags found".to_string(),
            s => format!("No tags match “{}”.", escape(s)),
        };
        ctx.send(
            poise::CreateReply::default()
                .content(text)
                .ephemeral(true)
                .allowed_mentions(serenity::CreateAllowedMentions::new()),
        )
        .await?;
        return Ok(());
    }

    let store = store(data)?;
    let prefix = format!("tags:{}:", ctx.id());
    let reply = poise::CreateReply::default()
        .content(list.heading())
        .components(list.components(&prefix))
        .allowed_mentions(serenity::CreateAllowedMentions::new())
        .ephemeral(true);
    let embeds = list.embeds(store.as_ref()).into_iter();
    let reply = embeds.fold(reply, |reply, embed| reply.embed(embed));
    let handle = ctx.send(reply).await?;

    loop {
        let press = serenity::ComponentInteractionCollector::new(ctx.serenity_context())
            .filter({
                let prefix = prefix.clone();
                move |i| i.data.custom_id.starts_with(&prefix)
            })
            .timeout(TIMEOUT)
            .await;
        let Some(press) = press else {
            let _ = handle.delete(ctx).await;
            return Ok(());
        };

        let action = press.data.custom_id.strip_prefix(&prefix);
        match (action.unwrap_or_default(), &press.data.kind) {
            ("prev", _) => list.turn_to(list.page.saturating_sub(1)),
            ("next", _) => list.turn_to(list.page + 1),
            ("sort", ComponentInteractionDataKind::StringSelect { values }) => {
                if let Some(sort) = values.first().and_then(|v| Sort::from_id(v)) {
                    list.sort_by(sort);
                }
            }
            ("stop", _) => {
                press
                    .create_response(ctx, CreateInteractionResponse::Acknowledge)
                    .await?;
                press.delete_response(ctx).await?;
                return Ok(());
            }
            _ => {}
        }

        press
            .create_response(
                ctx,
                CreateInteractionResponse::UpdateMessage(
                    CreateInteractionResponseMessage::new()
                        .content(list.heading())
                        .embeds(list.embeds(store.as_ref()))
                        .components(list.components(&prefix))
                        .allowed_mentions(serenity::CreateAllowedMentions::new()),
                ),
            )
            .await?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAT: &str = "https://cdn.discordapp.com/attachments/1/2/cat.png?ex=1";

    fn listed(id: i32, name: &str, content: &str, uses: i64) -> Listed {
        Listed {
            tag: db::Tag {
                id,
                user_id: 5,
                name: name.into(),
                content: content.into(),
                file_key: None,
                file_name: None,
                file_url: None,
            },
            uses,
            last_used: (uses > 0)
                .then(|| chrono::DateTime::from_timestamp(1_800_000_000, 0).unwrap()),
        }
    }

    fn stored(id: i32, name: &str) -> Listed {
        let mut l = listed(id, name, CAT, 0);
        l.tag.file_key = Some("abc.png".into());
        l.tag.file_name = Some("cat.png".into());
        l.tag.file_url = Some(CAT.into());
        l
    }

    fn names(list: &List) -> Vec<&str> {
        list.tags.iter().map(|t| t.tag.name.as_str()).collect()
    }

    #[test]
    fn sorts() {
        let tags = vec![
            listed(1, "b", "x", 2),
            listed(2, "C", "x", 0),
            listed(3, "a", "x", 5),
            listed(4, "d", "x", 0),
        ];
        let mut list = List::new(tags, "");
        assert_eq!(names(&list), ["a", "b", "d", "C"]);
        list.turn_to(9);
        assert_eq!(list.page, 0);
        list.sort_by(Sort::Newest);
        assert_eq!(names(&list), ["d", "a", "C", "b"]);
        list.sort_by(Sort::Name);
        assert_eq!(names(&list), ["a", "b", "C", "d"]);
    }

    #[test]
    fn searches_names_and_text_but_not_picture_links() {
        let tags = || {
            vec![
                listed(1, "SadCat", "x", 0),
                listed(2, "frog", "my CAT", 0),
                stored(3, "dog"),
                listed(4, "bird", CAT, 0),
            ]
        };
        assert_eq!(names(&List::new(tags(), " cat ")), ["frog", "SadCat"]);
        assert_eq!(names(&List::new(tags(), "discord")), [""; 0]);
        assert_eq!(List::new(tags(), "").tags.len(), 4);
        assert_eq!(
            List::new(tags(), "cat").heading(),
            "**2 tags** matching “cat” · page 1 of 1"
        );
    }

    #[test]
    fn describes_a_tag() {
        assert_eq!(describe(&stored(1, "a")), "Saved by <@5>");
        assert_eq!(
            describe(&listed(1, "a", "*hi*\nthere", 1)),
            "\\*hi\\* there\nSaved by <@5> · used once, <t:1800000000:R>"
        );
        assert_eq!(
            describe(&listed(1, "a", "https://youtu.be/a_b_c", 3)),
            "[youtu.be](https://youtu.be/a_b_c)\nSaved by <@5> · used 3 times, last <t:1800000000:R>"
        );
    }

    #[test]
    fn shows_the_stored_picture() {
        let store = super::super::store::tests::store("https://bucket.example");
        let url = thumbnail(&stored(1, "a").tag, Some(&store)).unwrap();
        assert!(url.starts_with("https://bucket.example/tags/abc.png?"));
        assert_eq!(thumbnail(&stored(1, "a").tag, None).unwrap(), CAT);
        assert_eq!(thumbnail(&listed(1, "a", "hello", 0).tag, None), None);
        let video = CAT.replace(".png", ".mp4");
        assert_eq!(thumbnail(&listed(1, "a", &video, 0).tag, None), None);
    }

    /// Discord refuses a message over 6000 characters of embeds.
    #[test]
    fn a_full_page_fits_in_one_message() {
        let tags = (0..25)
            .map(|i| listed(i, &"n*".repeat(120), &"*x".repeat(1000), 9_999))
            .collect();
        let mut list = List::new(tags, "");
        assert_eq!(list.pages(), 3);
        let embeds = serde_json::to_value(list.embeds(None)).unwrap();
        let embeds = embeds.as_array().unwrap();
        let total: usize = embeds
            .iter()
            .flat_map(|e| [&e["title"], &e["description"]])
            .map(|t| t.as_str().unwrap().chars().count())
            .sum();
        assert_eq!(embeds.len(), TAGS_PER_PAGE);
        assert!(total <= 6000, "{total}");

        list.turn_to(2);
        assert_eq!(list.embeds(None).len(), 5);
        let row = serde_json::to_string(&list.components("p:")).unwrap();
        assert!(row.contains("p:prev") && !row.contains("p:next") && row.contains("p:sort"));
    }
}
