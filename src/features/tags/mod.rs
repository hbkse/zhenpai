//! Tags: save a picture or some text under a name, and post it with `!<name>`.
//!
//! Tags are looked up globally by name (the guild is stored but not used for
//! lookup, since 2023-08-25). `content` is always the original text or link. When
//! the bot also has its own copy of the linked file, it posts that instead of the link.

mod db;
mod import;
mod list;
mod store;

use poise::serenity_prelude as serenity;
use serenity::{AutocompleteChoice, CreateAttachment, CreateMessage};

use crate::bot::{Command, Context, Data, Error};
use store::{Store, StoredFile};

/// Discord's limit on the number and length of autocomplete choices.
const MAX_CHOICES: usize = 25;
const MAX_CHOICE_LEN: usize = 100;

pub fn commands() -> Vec<Command> {
    vec![
        tag(),
        save(),
        update(),
        delete(),
        list::taglist(),
        list::tags(),
    ]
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
        && let Some(tag) = db::get_tag(&data.pool, name).await?
    {
        let (text, file) = to_post(data, &tag).await;
        let mut reply = CreateMessage::new().content(text);
        if let Some(file) = file {
            reply = reply.add_file(file);
        }
        message.channel_id.send_message(ctx, reply).await?;
        record_use(data, &tag).await;
    }
    Ok(())
}

pub async fn start(_ctx: &serenity::Context, data: &Data) {
    let data = data.clone();
    tokio::spawn(async move { import::run(&data).await });
}

const PREFIX: &str = "!";

/// The rest of the message, verbatim. A newtype instead of `String` because
/// poise's `#[rest]` expansion emits unreachable code for infallible conversions.
struct Rest(String);

impl std::str::FromStr for Rest {
    type Err = crate::util::ArgsError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(Rest(s.to_owned()))
    }
}

/// `!foo bar` -> `foo`.
fn tag_name_from_message<'a>(content: &'a str, prefix: &str) -> Option<&'a str> {
    let first = content.split(' ').next()?;
    first.strip_prefix(prefix)
}

fn store(data: &Data) -> Result<Option<Store>, Error> {
    let config = data.config.tag_bucket.as_ref();
    config.map(|c| Store::new(c, &data.http)).transpose()
}

/// What to post for a tag: the bot's own copy of the file if it has one, otherwise
/// the saved text or link.
async fn to_post(data: &Data, tag: &db::Tag) -> (String, Option<CreateAttachment>) {
    let Some(file) = tag.file() else {
        return (tag.content.clone(), None);
    };
    let bytes = match store(data) {
        Ok(Some(store)) => store.get(&file.key).await,
        Ok(None) => return (tag.content.clone(), None),
        Err(e) => Err(e),
    };
    match bytes {
        Ok(bytes) => (
            text_without_file(&tag.content, &file.url),
            Some(CreateAttachment::bytes(bytes, file.name)),
        ),
        Err(e) => {
            tracing::error!("couldn't read a tag's file, posted its link instead: {e}");
            (tag.content.clone(), None)
        }
    }
}

fn text_without_file(content: &str, url: &str) -> String {
    content.replacen(url, "", 1).trim().to_string()
}

/// Not worth failing the command over: the tag has already been posted.
async fn record_use(data: &Data, tag: &db::Tag) {
    if let Err(e) = db::record_use(&data.pool, tag.id).await {
        tracing::error!("couldn't record that a tag was used: {e}");
    }
}

// ---------------------------------------------------------------------------
// What to save
// ---------------------------------------------------------------------------

/// A file to copy: its link and its filename.
#[derive(Debug, Clone, PartialEq)]
struct Linked {
    url: String,
    name: String,
}

/// The text and attachments of one message.
#[derive(Debug, Default)]
struct Source {
    text: String,
    files: Vec<Linked>,
}

impl Source {
    fn new(text: &str, attachments: &[serenity::Attachment]) -> Self {
        Self {
            text: text.trim().to_string(),
            files: attachments
                .iter()
                .map(|a| Linked {
                    url: a.url.clone(),
                    name: a.filename.clone(),
                })
                .collect(),
        }
    }

    fn is_empty(&self) -> bool {
        self.text.is_empty() && self.files.is_empty()
    }
}

/// Decide what a tag holds. What the user typed or attached wins over the message
/// they replied to. Returns the content and the file to copy, if any.
fn choose(
    own: Source,
    replied_to: Option<Source>,
) -> Result<(String, Option<Linked>), &'static str> {
    let source = if own.is_empty() {
        replied_to.unwrap_or_default()
    } else {
        own
    };
    if source.is_empty() {
        return Err(
            "There's nothing to save. Put text or a link after the name, attach a picture, or reply to a message that has one.",
        );
    }
    let mut files = source.files;
    if files.len() > 1 {
        return Err("A tag can only hold one picture, and that message has more.");
    }
    let content = match files.first() {
        Some(file) if source.text.is_empty() => file.url.clone(),
        Some(file) => format!("{}\n{}", source.text, file.url),
        None => source.text,
    };
    if content.chars().count() > MAX_CONTENT_LEN {
        return Err("That's too long to save.");
    }
    let file = files.pop().or_else(|| discord_file(&content));
    Ok((content, file))
}

/// The size of the `content` column.
const MAX_CONTENT_LEN: usize = 4800;

/// The first link to a file on Discord's own servers. Only these are fetched: the
/// bot must not open any address that a user gives it.
fn discord_file(content: &str) -> Option<Linked> {
    content.split_whitespace().find_map(|word| {
        let url = reqwest::Url::parse(word).ok()?;
        let host = url.host_str()?;
        if url.scheme() != "https"
            || url.port().is_some()
            || !(host == "cdn.discordapp.com" || host.ends_with(".discordapp.net"))
        {
            return None;
        }
        let name = url.path_segments()?.next_back()?;
        name.contains('.').then(|| Linked {
            url: word.to_string(),
            name: name.to_string(),
        })
    })
}

struct NewTag {
    content: String,
    file: Option<StoredFile>,
    /// Added to the reply when the picture couldn't be copied.
    warning: &'static str,
}

/// Work out what the command should save and copy its file. `Err` is for the user.
async fn new_tag(
    ctx: poise::PrefixContext<'_, Data, Error>,
    typed: Option<Rest>,
) -> Result<NewTag, &'static str> {
    let own = Source::new(
        &typed.map(|r| r.0).unwrap_or_default(),
        &ctx.msg.attachments,
    );
    let replied_to = ctx
        .msg
        .referenced_message
        .as_ref()
        .map(|m| Source::new(&m.content, &m.attachments));
    let (content, linked) = choose(own, replied_to)?;

    let mut tag = NewTag {
        content,
        file: None,
        warning: "",
    };
    let store = store(ctx.data()).unwrap_or_else(|e| {
        tracing::error!("the tag bucket's settings are wrong: {e}");
        None
    });
    if let (Some(linked), Some(store)) = (linked, store) {
        match store.copy(&linked.url, &linked.name).await {
            Ok(file) => tag.file = Some(file),
            Err(e) => {
                tracing::warn!("couldn't copy a tag's file: {e}");
                tag.warning = " I couldn't keep my own copy of the file, so the tag stops working if the original is deleted.";
            }
        }
    }
    Ok(tag)
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

/// Get a tag by name
#[poise::command(
    discard_spare_arguments,
    prefix_command,
    slash_command,
    install_context = "Guild|User",
    interaction_context = "Guild|BotDm|PrivateChannel"
)]
async fn tag(
    ctx: Context<'_>,
    #[description = "The tag's name"]
    #[autocomplete = "autocomplete_tag"]
    tag_name: String,
) -> Result<(), Error> {
    let data = ctx.data();
    let Some(tag) = db::get_tag(&data.pool, &tag_name).await? else {
        ctx.say(format!("Tag **{tag_name}** doesn't exist")).await?;
        return Ok(());
    };
    if tag.file().is_some() {
        // Fetching the file can take longer than Discord waits for an answer.
        ctx.defer().await?;
    }
    let (text, file) = to_post(data, &tag).await;
    let mut reply = poise::CreateReply::default().content(text);
    if let Some(file) = file {
        reply = reply.attachment(file);
    }
    ctx.send(reply).await?;
    record_use(data, &tag).await;
    Ok(())
}

async fn autocomplete_tag(ctx: Context<'_>, partial: &str) -> serenity::CreateAutocompleteResponse {
    let names = db::names(&ctx.data().pool).await.unwrap_or_else(|e| {
        tracing::warn!("couldn't suggest tags: {e}");
        Vec::new()
    });
    let choices = suggestions(names, partial)
        .into_iter()
        .map(AutocompleteChoice::from)
        .collect();
    serenity::CreateAutocompleteResponse::new().set_choices(choices)
}

/// Names containing `partial`, those starting with it first.
fn suggestions(names: Vec<String>, partial: &str) -> Vec<String> {
    let partial = partial.trim().trim_start_matches(PREFIX).to_lowercase();
    let mut names: Vec<String> = names
        .into_iter()
        .filter(|n| n.chars().count() <= MAX_CHOICE_LEN && n.to_lowercase().contains(&partial))
        .collect();
    names.sort_by_key(|n| {
        let lower = n.to_lowercase();
        (!lower.starts_with(&partial), lower)
    });
    names.truncate(MAX_CHOICES);
    names
}

/// Save a tag: text, a link, an attached picture, or the message you reply to
#[poise::command(prefix_command, guild_only)]
async fn save(
    ctx: poise::PrefixContext<'_, Data, Error>,
    tag_name: String,
    #[rest] content: Option<Rest>,
) -> Result<(), Error> {
    let pool = &ctx.data().pool;
    if db::get_tag(pool, &tag_name).await?.is_some() {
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

    let guild_id = ctx.guild_id().ok_or("save used outside a guild")?;
    let new = match new_tag(ctx, content).await {
        Ok(new) => new,
        Err(problem) => {
            ctx.say(problem).await?;
            return Ok(());
        }
    };
    db::create_tag(
        pool,
        &tag_name,
        &new.content,
        new.file.as_ref(),
        guild_id.get() as i64,
        ctx.author().id.get() as i64,
    )
    .await?;
    ctx.say(format!("Tag **{tag_name}** created.{}", new.warning))
        .await?;
    Ok(())
}

/// Update an existing tag. Takes the same things as !save
#[poise::command(prefix_command)]
async fn update(
    ctx: poise::PrefixContext<'_, Data, Error>,
    tag_name: String,
    #[rest] content: Option<Rest>,
) -> Result<(), Error> {
    let pool = &ctx.data().pool;
    if db::get_tag(pool, &tag_name).await?.is_none() {
        ctx.say(format!("Tag **{tag_name}** doesn't exist")).await?;
        return Ok(());
    }
    let new = match new_tag(ctx, content).await {
        Ok(new) => new,
        Err(problem) => {
            ctx.say(problem).await?;
            return Ok(());
        }
    };
    db::update_tag(
        pool,
        &tag_name,
        &new.content,
        new.file.as_ref(),
        ctx.author().id.get() as i64,
    )
    .await?;
    ctx.say(format!("Tag **{tag_name}** updated.{}", new.warning))
        .await?;
    Ok(())
}

/// Delete a tag
#[poise::command(discard_spare_arguments, prefix_command)]
async fn delete(ctx: Context<'_>, tag_name: String) -> Result<(), Error> {
    let reply = if db::delete_tag(&ctx.data().pool, &tag_name).await? {
        format!("Tag **{tag_name}** deleted.")
    } else {
        format!("Tag **{tag_name}** doesn't exist")
    };
    ctx.say(reply).await?;
    Ok(())
}

/// Whether `name` is a top-level prefix command or one of its aliases.
fn conflicts_with_command(commands: &[Command], name: &str) -> bool {
    commands
        .iter()
        .filter(|c| c.prefix_action.is_some())
        .any(|c| c.name == name || c.aliases.iter().any(|a| a == name))
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAT: &str = "https://cdn.discordapp.com/attachments/1/2/cat.png?ex=1&hm=2";

    fn source(text: &str, files: &[&str]) -> Source {
        Source {
            text: text.into(),
            files: files.iter().map(|url| linked(url)).collect(),
        }
    }

    fn linked(url: &str) -> Linked {
        Linked {
            url: url.into(),
            name: "cat.png".into(),
        }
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
    fn saves_typed_text_and_links_as_they_are() {
        assert_eq!(
            choose(source("hello  world", &[]), None),
            Ok(("hello  world".into(), None))
        );
        assert_eq!(
            choose(source(CAT, &[]), None),
            Ok((CAT.into(), Some(linked(CAT))))
        );
        let elsewhere = "https://example.com/cat.png";
        assert_eq!(
            choose(source(elsewhere, &[]), None),
            Ok((elsewhere.into(), None))
        );
    }

    #[test]
    fn saves_an_attached_picture() {
        assert_eq!(
            choose(source("", &[CAT]), None),
            Ok((CAT.into(), Some(linked(CAT))))
        );
        let (content, file) = choose(source("look", &[CAT]), None).unwrap();
        assert_eq!(content, format!("look\n{CAT}"));
        assert_eq!(text_without_file(&content, &file.unwrap().url), "look");
    }

    #[test]
    fn saves_the_message_replied_to() {
        assert_eq!(
            choose(source("", &[]), Some(source("", &[CAT]))),
            Ok((CAT.into(), Some(linked(CAT))))
        );
        // What the user typed still wins, as it did before replies worked.
        assert_eq!(
            choose(source("mine", &[]), Some(source("theirs", &[CAT]))),
            Ok(("mine".into(), None))
        );
    }

    #[test]
    fn explains_what_it_cannot_save() {
        assert!(choose(source("", &[]), None).is_err());
        assert!(choose(source("", &[]), Some(source("", &[]))).is_err());
        assert!(choose(source("", &[CAT, CAT]), None).is_err());
        assert!(choose(source(&"x".repeat(4801), &[]), None).is_err());
    }

    #[test]
    fn only_fetches_from_discord() {
        assert!(discord_file(&format!("look {CAT} nice")).is_some());
        for url in [
            "http://cdn.discordapp.com/a/cat.png",
            "https://cdn.discordapp.com:8080/a/cat.png",
            "https://cdn.discordapp.com.evil.com/cat.png",
            "https://evildiscordapp.net/cat.png",
            "https://cdn.discordapp.com@evil.com/cat.png",
            "https://postgres.railway.internal/cat.png",
            "https://cdn.discordapp.com/",
        ] {
            assert_eq!(discord_file(url), None, "{url}");
        }
    }

    #[test]
    fn suggests_names() {
        let names = || ["Catjam", "sadcat", "dog"].map(String::from).to_vec();
        assert_eq!(suggestions(names(), "cat"), ["Catjam", "sadcat"]);
        assert_eq!(suggestions(names(), "!DOG"), ["dog"]);
        assert_eq!(suggestions(names(), "").len(), 3);
        assert_eq!(suggestions(vec!["x".into(); 40], "x").len(), MAX_CHOICES);
    }
}
