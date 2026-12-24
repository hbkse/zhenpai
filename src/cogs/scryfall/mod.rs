//! /scryfall: look up a Magic card and post it.
//!
//! A query that means one card posts it right away. Anything else opens a menu only the user
//! can see, and nothing reaches the channel until they press Post.

mod api;
mod session;

use std::sync::LazyLock;
use std::time::Duration;

use poise::serenity_prelude as serenity;
use serenity::futures::StreamExt;
use serenity::{
    ActionRowComponent, AutocompleteChoice, ComponentInteraction, ComponentInteractionDataKind,
    CreateActionRow, CreateButton, CreateEmbed, CreateInputText, CreateInteractionResponse,
    CreateInteractionResponseFollowup, EditInteractionResponse, InputTextStyle, ModalInteraction,
};

use crate::bot::{Command, Context, Data, Error};
use api::{Api, Card};
use session::{Action, Request, Session, Start, Step};

/// Discord drops a command that gets no answer in 3 seconds. If Scryfall takes
/// longer than this, show "thinking" first.
const ANSWER_WITHIN: Duration = Duration::from_millis(1800);

/// How long an unused menu stays open. Must be under the 15 minutes that Discord
/// lets us edit it for.
const MENU_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// Discord's limit on the number and length of autocomplete choices.
const MAX_CHOICES: usize = 25;
const MAX_CHOICE_LEN: usize = 100;

const MAX_QUERY_LEN: u16 = 300;

/// Marks the Flip button on posted cards, which must keep working after a restart.
const FLIP_PREFIX: &str = "scryfall-flip";

static API: LazyLock<Api> = LazyLock::new(Api::new);

pub fn commands() -> Vec<Command> {
    vec![scryfall()]
}

pub async fn on_event(
    ctx: &serenity::Context,
    event: &serenity::FullEvent,
    _data: &Data,
) -> Result<(), Error> {
    if let serenity::FullEvent::InteractionCreate {
        interaction: serenity::Interaction::Component(press),
    } = event
        && let Some((id, side)) = parse_flip_id(&press.data.custom_id)
    {
        flip_posted_card(ctx, press, id, side).await?;
    }
    Ok(())
}

pub async fn start(_ctx: &serenity::Context, _data: &Data) {}

/// Post a Magic card from Scryfall
#[poise::command(
    slash_command,
    install_context = "Guild|User",
    interaction_context = "Guild|BotDm|PrivateChannel"
)]
async fn scryfall(
    ctx: poise::ApplicationContext<'_, Data, Error>,
    #[description = "A card name, or any Scryfall search like t:dragon c:r mv<=4"]
    #[autocomplete = "autocomplete_card"]
    #[max_length = 300]
    query: String,
    #[description = "Only look in this set"]
    #[autocomplete = "autocomplete_set"]
    set: Option<String>,
    #[description = "Choose which print to post"] choose_print: Option<bool>,
) -> Result<(), Error> {
    let request = Request {
        query,
        set,
        choose_print: choose_print.unwrap_or(false),
    };
    let start = Session::start(&API, request);
    tokio::pin!(start);
    let (start, deferred) = match tokio::time::timeout(ANSWER_WITHIN, &mut start).await {
        Ok(start) => (start, false),
        Err(_) => {
            ctx.defer_response(true).await?;
            (start.await, true)
        }
    };

    let http = ctx.http();
    let token = &ctx.interaction.token;
    match start {
        Start::Post(card) if deferred => {
            // "Thinking" was private, and it has to be replaced before a public message can follow.
            edit(http, token, notice_message("Posting...")).await?;
            post(http, token, &card, 0).await?;
            http.delete_original_interaction_response(token).await?;
        }
        Start::Post(card) => {
            ctx.send(
                poise::CreateReply::default()
                    .embed(card_embed(&card, 0))
                    .components(flip_row(&card, 0)),
            )
            .await?;
        }
        Start::Menu(session) => run_menu(ctx, session, deferred).await?,
    }
    Ok(())
}

async fn run_menu(
    ctx: poise::ApplicationContext<'_, Data, Error>,
    mut session: Session,
    deferred: bool,
) -> Result<(), Error> {
    let http = ctx.http();
    let prefix = format!("scryfall:{}:", ctx.interaction.id);
    let custom_id = |action: &str| format!("{prefix}{action}");

    // Listen before the menu appears, so that no click is missed.
    let shard = ctx.serenity_context();
    let mut presses = std::pin::pin!(
        serenity::ComponentInteractionCollector::new(shard)
            .author_id(ctx.interaction.user.id)
            .filter({
                let prefix = prefix.clone();
                move |i| i.data.custom_id.starts_with(&prefix)
            })
            .stream()
    );
    let mut modals = std::pin::pin!(
        serenity::ModalInteractionCollector::new(shard)
            .author_id(ctx.interaction.user.id)
            .filter({
                let prefix = prefix.clone();
                move |i| i.data.custom_id.starts_with(&prefix)
            })
            .stream()
    );

    if deferred {
        edit(
            http,
            &ctx.interaction.token,
            menu_message(&session, custom_id),
        )
        .await?;
    } else {
        let (embed, components) = session.render(custom_id);
        ctx.send(
            poise::CreateReply::default()
                .content(session.notice())
                .embed(embed)
                .components(components)
                .ephemeral(true),
        )
        .await?;
    }

    // Each click brings a new token that can edit the menu for another 15 minutes.
    let mut token = ctx.interaction.token.clone();
    loop {
        let action = tokio::select! {
            Some(press) = presses.next() => {
                let Some(action) = press_action(&press, &prefix) else {
                    // A form has to be the first answer to a click.
                    let form = refine_form(session.request(), custom_id("refine"));
                    press
                        .create_response(http, CreateInteractionResponse::Modal(form))
                        .await?;
                    continue;
                };
                press
                    .create_response(http, CreateInteractionResponse::Acknowledge)
                    .await?;
                token = press.token;
                action
            }
            Some(modal) = modals.next() => {
                modal
                    .create_response(http, CreateInteractionResponse::Acknowledge)
                    .await?;
                let action = refine_action(&modal);
                token = modal.token;
                action
            }
            () = tokio::time::sleep(MENU_TIMEOUT) => {
                let text = "This menu timed out. Run /scryfall again to start over.";
                edit(http, &token, notice_message(text)).await?;
                return Ok(());
            }
        };

        match session.step(&API, action).await {
            Step::Show => edit(http, &token, menu_message(&session, custom_id)).await?,
            Step::Cancel => {
                http.delete_original_interaction_response(&token).await?;
                return Ok(());
            }
            Step::Post(card, side) => {
                post(http, &token, &card, side).await?;
                http.delete_original_interaction_response(&token).await?;
                return Ok(());
            }
        }
    }
}

/// What a click means, or `None` for Refine search, which opens a form instead.
fn press_action(press: &ComponentInteraction, prefix: &str) -> Option<Action> {
    if let ComponentInteractionDataKind::StringSelect { values } = &press.data.kind {
        return Some(Action::Pick(values.first().cloned().unwrap_or_default()));
    }
    match press.data.custom_id.strip_prefix(prefix)? {
        "suggestion" => Some(Action::Suggestion),
        "previous" => Some(Action::Previous),
        "next" => Some(Action::Next),
        "back" => Some(Action::Back),
        "print" => Some(Action::ChangePrint),
        "flip" => Some(Action::Flip),
        "post" => Some(Action::Post),
        "cancel" => Some(Action::Cancel),
        _ => None,
    }
}

fn refine_form(request: &Request, custom_id: String) -> serenity::CreateModal {
    let query = CreateInputText::new(
        InputTextStyle::Short,
        "Card name or Scryfall search",
        "query",
    )
    .value(&request.query)
    .max_length(MAX_QUERY_LEN);
    let set = CreateInputText::new(InputTextStyle::Short, "Set name or code (optional)", "set")
        .value(request.set.as_deref().unwrap_or_default())
        .max_length(100)
        .required(false);
    serenity::CreateModal::new(custom_id, "Refine search").components(vec![
        CreateActionRow::InputText(query),
        CreateActionRow::InputText(set),
    ])
}

fn refine_action(modal: &ModalInteraction) -> Action {
    let field = |name: &str| {
        modal
            .data
            .components
            .iter()
            .flat_map(|row| &row.components)
            .find_map(|c| match c {
                ActionRowComponent::InputText(input) if input.custom_id == name => {
                    input.value.clone()
                }
                _ => None,
            })
    };
    Action::Refine {
        query: field("query").unwrap_or_default(),
        set: field("set"),
    }
}

fn menu_message(session: &Session, id: impl Fn(&str) -> String) -> EditInteractionResponse {
    let (embed, components) = session.render(id);
    EditInteractionResponse::new()
        .content(session.notice())
        .embed(embed)
        .components(components)
}

/// Replaces the whole menu with a line of text.
fn notice_message(text: &str) -> EditInteractionResponse {
    EditInteractionResponse::new()
        .content(text)
        .embeds(Vec::new())
        .components(Vec::new())
}

async fn edit(
    http: &serenity::Http,
    token: &str,
    message: EditInteractionResponse,
) -> Result<(), Error> {
    http.edit_original_interaction_response(token, &message, Vec::new())
        .await?;
    Ok(())
}

/// Post a card for everyone to see.
async fn post(http: &serenity::Http, token: &str, card: &Card, side: usize) -> Result<(), Error> {
    let message = CreateInteractionResponseFollowup::new()
        .embed(card_embed(card, side))
        .components(flip_row(card, side));
    http.create_followup_message(token, &message, Vec::new())
        .await?;
    Ok(())
}

/// The whole card, never just its art, which also keeps the artist and copyright
/// line that Scryfall asks to leave visible.
fn card_embed(card: &Card, side: usize) -> CreateEmbed {
    let (image, artist) = card.side(side);
    let mut footer = session::print_name(card);
    if let Some(artist) = artist {
        footer.push_str(&format!(" · Illustrated by {artist}"));
    }
    let embed = CreateEmbed::new()
        .title(truncate(&escape(&card.name), 256))
        .url(&card.scryfall_uri)
        .footer(serenity::CreateEmbedFooter::new(footer));
    match image {
        Some(url) => embed.image(url),
        None => embed.description("Scryfall has no image of this card."),
    }
}

/// The button that turns a posted two-sided card over. Its id says what to show next,
/// so it needs no memory of the post.
fn flip_row(card: &Card, side: usize) -> Vec<CreateActionRow> {
    if card.sides() < 2 {
        return Vec::new();
    }
    let next = (side + 1) % card.sides();
    vec![CreateActionRow::Buttons(vec![
        CreateButton::new(format!("{FLIP_PREFIX}:{}:{next}", card.id))
            .label("Flip card")
            .style(serenity::ButtonStyle::Secondary),
    ])]
}

fn parse_flip_id(custom_id: &str) -> Option<(&str, usize)> {
    let mut parts = custom_id.split(':');
    if parts.next()? != FLIP_PREFIX {
        return None;
    }
    let id = parts.next()?;
    let side = parts.next()?.parse().ok()?;
    Some((id, side))
}

async fn flip_posted_card(
    ctx: &serenity::Context,
    press: &ComponentInteraction,
    id: &str,
    side: usize,
) -> Result<(), Error> {
    press
        .create_response(ctx, CreateInteractionResponse::Acknowledge)
        .await?;
    let text = match API.card(id).await {
        Ok(Some(card)) => {
            let message = EditInteractionResponse::new()
                .embed(card_embed(&card, side))
                .components(flip_row(&card, side));
            press.edit_response(ctx, message).await?;
            return Ok(());
        }
        Ok(None) => "Scryfall doesn't have that card any more.".to_string(),
        Err(problem) => problem.to_string(),
    };
    let reply = CreateInteractionResponseFollowup::new()
        .content(text)
        .ephemeral(true);
    press.create_followup(ctx, reply).await?;
    Ok(())
}

/// A suggestion that arrives after Discord's 3 second limit is an error, so give up before then.
async fn in_time<T: Default>(lookup: impl Future<Output = Result<T, api::Problem>>) -> T {
    match tokio::time::timeout(Duration::from_secs(2), lookup).await {
        Ok(Ok(found)) => found,
        _ => T::default(),
    }
}

async fn autocomplete_card(
    _ctx: Context<'_>,
    partial: &str,
) -> serenity::CreateAutocompleteResponse {
    let partial = partial.trim();
    // Scryfall suggests nothing for a single letter, and searches aren't card names.
    let names = if partial.chars().count() < 2 || partial.contains(['=', '<', '>']) {
        Vec::new()
    } else {
        in_time(API.autocomplete(partial)).await
    };
    let choices = names
        .into_iter()
        .filter(|name| name.chars().count() <= MAX_CHOICE_LEN)
        .take(MAX_CHOICES)
        .map(AutocompleteChoice::from)
        .collect();
    serenity::CreateAutocompleteResponse::new().set_choices(choices)
}

async fn autocomplete_set(
    _ctx: Context<'_>,
    partial: &str,
) -> serenity::CreateAutocompleteResponse {
    let sets = in_time(API.sets()).await;
    let choices = matching_sets(&sets, partial)
        .into_iter()
        .map(|set| {
            let code = set.code.to_uppercase();
            AutocompleteChoice::new(
                format!("{} ({code})", truncate(&set.name, 80)),
                set.code.clone(),
            )
        })
        .collect();
    serenity::CreateAutocompleteResponse::new().set_choices(choices)
}

/// Sets to suggest: the one with exactly this code, then names containing it, newest first.
fn matching_sets<'a>(sets: &'a [api::Set], partial: &str) -> Vec<&'a api::Set> {
    let partial = partial.trim().to_lowercase();
    let mut matches: Vec<&api::Set> = sets
        .iter()
        .filter(|s| !matches!(s.set_type.as_str(), "token" | "minigame"))
        .filter(|s| s.code.starts_with(&partial) || s.name.to_lowercase().contains(&partial))
        .collect();
    matches.sort_by_key(|s| s.code != partial);
    matches.truncate(MAX_CHOICES);
    matches
}

/// Cut text to at most `max` characters.
fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut short: String = text.chars().take(max - 1).collect();
    short.push('…');
    short
}

/// Stop names like "_____" from being read as Markdown.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(c, '\\' | '*' | '_' | '~' | '`' | '|' | '[' | ']') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flip_ids_round_trip() {
        assert_eq!(parse_flip_id("scryfall-flip:abc-1:1"), Some(("abc-1", 1)));
        assert_eq!(parse_flip_id("scryfall:123:flip"), None);
        assert_eq!(parse_flip_id("scryfall-flip:abc"), None);
    }

    #[test]
    fn text_helpers() {
        assert_eq!(truncate("héllo", 5), "héllo");
        assert_eq!(truncate("héllo!", 5), "héll…");
        assert_eq!(escape("_____ [a]"), r"\_\_\_\_\_ \[a\]");
    }

    #[test]
    fn set_suggestions() {
        let set = |code: &str, name: &str, set_type: &str| api::Set {
            code: code.into(),
            name: name.into(),
            set_type: set_type.into(),
        };
        let sets = [
            set("m10x", "Magic 2010 Extras", "promo"),
            set("tm10", "Magic 2010 Tokens", "token"),
            set("m10", "Magic 2010", "core"),
            set("lea", "Limited Edition Alpha", "core"),
        ];
        let codes = |partial| -> Vec<&str> {
            matching_sets(&sets, partial)
                .iter()
                .map(|s| s.code.as_str())
                .collect()
        };
        assert_eq!(codes("M10"), ["m10", "m10x"]);
        assert_eq!(codes("alpha"), ["lea"]);
        assert_eq!(codes(""), ["m10x", "m10", "lea"]);
    }
}
