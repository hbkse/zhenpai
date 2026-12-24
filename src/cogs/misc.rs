//! Miscellaneous commands (port of cogs/misc.py).

use std::time::Duration;

use chrono::{Datelike, NaiveDate, TimeZone};
use poise::serenity_prelude as serenity;
use rand::RngExt;
use serenity::{EditMember, GetMessages, Message, MessageId, ReactionType, Timestamp, User};

use crate::bot::{Command, Context, Data, Error};
use crate::util::ArgsError;

pub fn commands() -> Vec<Command> {
    vec![
        ping(),
        echo(),
        asaman(),
        timeout(),
        deletelast(),
        nuke(),
        roll(),
        vietnam(),
        india(),
        japan(),
        pfp(),
        ben(),
    ]
}

pub async fn on_event(
    ctx: &serenity::Context,
    event: &serenity::FullEvent,
    _data: &Data,
) -> Result<(), Error> {
    if let serenity::FullEvent::Message { new_message } = event {
        if new_message.author.bot {
            return Ok(());
        }
        // ("based", ["based on", "based off"], "on what?") is disabled in the Python bot too.
        if let Some(response) = call_and_response(
            &new_message.content,
            "buy the dip",
            &["buy the dip with"],
            "with what?",
        ) {
            new_message.channel_id.say(ctx, response).await?;
        }
    }
    Ok(())
}

pub async fn start(_ctx: &serenity::Context, _data: &Data) {}

/// The prefix-command message that invoked `ctx`, if it was a prefix command.
fn invoking_message<'a>(ctx: Context<'a>) -> Option<&'a Message> {
    match ctx {
        poise::Context::Prefix(p) => Some(p.msg),
        poise::Context::Application(_) => None,
    }
}

#[poise::command(discard_spare_arguments, prefix_command)]
async fn ping(ctx: Context<'_>) -> Result<(), Error> {
    ctx.say("pong").await?;
    Ok(())
}

#[poise::command(discard_spare_arguments, prefix_command)]
async fn echo(ctx: Context<'_>, content: String) -> Result<(), Error> {
    ctx.say(content).await?;
    Ok(())
}

#[poise::command(discard_spare_arguments, prefix_command)]
async fn asaman(ctx: Context<'_>, remove: Option<i64>) -> Result<(), Error> {
    let remove = remove.unwrap_or(0);
    let Some(msg) = invoking_message(ctx) else {
        return Ok(());
    };

    let prev_content = if let Some(replied) = &msg.referenced_message {
        replied.content.clone()
    } else {
        let before = ctx
            .channel_id()
            .messages(ctx, GetMessages::new().before(msg.id).limit(1))
            .await?;
        match before.into_iter().next() {
            Some(m) => m.content,
            None => return Ok(()),
        }
    };

    let words: Vec<&str> = prev_content.split(' ').collect();
    let content = py_slice_from(&words, remove).join(" ");
    ctx.say(format!("why are you, as a man, {content}")).await?;
    Ok(())
}

/// Python `list[start:]` semantics, including negative starts.
fn py_slice_from<T>(items: &[T], start: i64) -> &[T] {
    let len = items.len() as i64;
    let idx = if start < 0 {
        (len + start).max(0)
    } else {
        start.min(len)
    };
    &items[idx as usize..]
}

/// Time yourself out. For your own good.
#[poise::command(discard_spare_arguments, prefix_command)]
async fn timeout(ctx: Context<'_>, minutes: Option<i64>) -> Result<(), Error> {
    let minutes = minutes.unwrap_or(1);
    if minutes > 1440 {
        ctx.say(
            "You can't time yourself out for more than 1440 minutes (24 hours). Just to be safe.",
        )
        .await?;
        return Ok(());
    }
    let guild_id = ctx.guild_id().ok_or("timeout used outside a guild")?;
    let until = chrono::Utc::now() + chrono::Duration::minutes(minutes);
    guild_id
        .edit_member(
            ctx,
            ctx.author().id,
            EditMember::new().disable_communication_until_datetime(Timestamp::from(until)),
        )
        .await?;
    ctx.say("Bye bye :wave:").await?;
    Ok(())
}

/// Delete messages with various filters.
///
/// Usage:
///   !deletelast N - Delete last N messages
///   !deletelast N @user - Delete last N messages from specific user
///   Reply to a message - Delete up to and including that message
#[poise::command(
    discard_spare_arguments,
    prefix_command,
    guild_only,
    required_permissions = "MANAGE_MESSAGES"
)]
async fn deletelast(ctx: Context<'_>, n: Option<i64>, user: Option<User>) -> Result<(), Error> {
    let Some(cmd_msg) = invoking_message(ctx) else {
        return Ok(());
    };
    let channel = ctx.channel_id();

    // Delete based on reply
    if let Some(target_id) = cmd_msg
        .message_reference
        .as_ref()
        .and_then(|r| r.message_id)
    {
        let target = match channel.message(ctx, target_id).await {
            Ok(m) => m,
            Err(e) if http_status(&e) == Some(404) => {
                ctx.say("❌ Target message not found.").await?;
                return Ok(());
            }
            Err(e) if http_status(&e) == Some(403) => {
                ctx.say("❌ No permission to access that message.").await?;
                return Ok(());
            }
            Err(e) => return Err(e.into()),
        };

        // Count messages from target to now (including the target message)
        let mut to_delete = vec![cmd_msg.id];
        for m in history_after(ctx, channel, target.id).await? {
            if m != cmd_msg.id {
                to_delete.push(m);
            }
        }
        to_delete.push(target.id);

        let count = to_delete.len();
        if count > 200 {
            ctx.say(format!(
                "❌ Cannot delete {count} messages (max 200). Target message is too far back that's kinda scary."
            ))
            .await?;
            return Ok(());
        }

        match delete_ids(ctx, channel, &to_delete).await {
            Ok(()) => tracing::info!(
                "User {} deleted {count} messages up to message {target_id} in {channel}",
                ctx.author().name
            ),
            Err(e) if boxed_http_status(&e) == Some(403) => {
                ctx.say("❌ Missing permissions to delete messages.")
                    .await?;
            }
            Err(e) => {
                ctx.say(format!("❌ Error deleting messages: {e}")).await?;
                tracing::error!("Error in deletelast reply command: {e}");
            }
        }
        return Ok(());
    }

    let Some(n) = n else {
        ctx.say("❌ Please provide a number of messages to delete or reply to a message.")
            .await?;
        return Ok(());
    };
    if n < 1 {
        ctx.say("❌ Please provide a valid number greater than 0.")
            .await?;
        return Ok(());
    }
    if n > 100 {
        ctx.say("bruh aint no way you tryna delete that much sounds kinda sus do it in batches of 100 so you dont wipe the entire channel").await?;
        return Ok(());
    }

    if let Some(user) = user {
        // Delete last N messages from specific user
        let mut to_delete = vec![cmd_msg.id];
        let mut count = 0;
        for m in history(ctx, channel, 500).await? {
            if m.id != cmd_msg.id && m.author.id == user.id {
                to_delete.push(m.id);
                count += 1;
                if count >= n {
                    break;
                }
            }
        }

        if to_delete.len() == 1 {
            ctx.say(format!(
                "❌ No messages found from {}.",
                user.display_name()
            ))
            .await?;
            return Ok(());
        }

        match delete_ids(ctx, channel, &to_delete).await {
            Ok(()) => tracing::info!(
                "User {} deleted {} messages from user {} in {channel}",
                ctx.author().name,
                to_delete.len(),
                user.id
            ),
            Err(e) if boxed_http_status(&e) == Some(403) => {
                ctx.say("❌ Missing permissions to delete messages.")
                    .await?;
            }
            Err(e) => {
                ctx.say(format!("❌ Error deleting messages: {e}")).await?;
                tracing::error!("Error in deletelast user command: {e}");
            }
        }
    } else {
        // Delete last N messages (the command message is the newest of them)
        let ids: Vec<MessageId> = history(ctx, channel, (n + 1) as usize)
            .await?
            .iter()
            .map(|m| m.id)
            .collect();
        delete_ids(ctx, channel, &ids).await?;
        tracing::info!(
            "User {} deleted {} messages in {channel}",
            ctx.author().name,
            ids.len()
        );
    }
    Ok(())
}

/// Delete all messages from a specified timeframe (in minutes) with confirmation.
///
/// Usage: !nuke <minutes>
/// Example: !nuke 5
/// Example: !nuke 30
/// Max: 2 hours (120 minutes)
#[poise::command(
    discard_spare_arguments,
    prefix_command,
    guild_only,
    required_permissions = "MANAGE_MESSAGES"
)]
async fn nuke(ctx: Context<'_>, minutes: i64) -> Result<(), Error> {
    if minutes < 1 {
        ctx.say("❌ Please provide a valid number of minutes greater than 0.")
            .await?;
        return Ok(());
    }
    if minutes > 120 {
        ctx.say("❌ Cannot nuke messages older than 120 minutes (2 hours).")
            .await?;
        return Ok(());
    }

    let cutoff = chrono::Utc::now() - chrono::Duration::minutes(minutes);
    let channel = ctx.channel_id();

    // History is newest-first, so everything after the first older message is older too.
    let to_delete: Vec<Message> = history(ctx, channel, 1000)
        .await?
        .into_iter()
        .take_while(|m| *m.timestamp >= cutoff)
        .collect();

    let count = to_delete.len();
    if count == 0 {
        ctx.say(format!(
            "❌ No messages found in the last {minutes} minute{}.",
            plural(minutes)
        ))
        .await?;
        return Ok(());
    }
    if count > 500 {
        ctx.say(format!(
            "❌ Found {count} messages in the last {minutes} minutes (max 500). Try a shorter time period."
        ))
        .await?;
        return Ok(());
    }

    let confirm = ctx
        .say(format!(
            "⚠️ **NUKE CONFIRMATION** ⚠️\n\
             This will delete **{count} message{}** from the last **{minutes} minute{}**.\n\
             React with ✅ to confirm or ❌ to cancel.",
            plural(count as i64),
            plural(minutes)
        ))
        .await?
        .into_message()
        .await?;

    confirm
        .react(ctx, ReactionType::Unicode("✅".into()))
        .await?;
    confirm
        .react(ctx, ReactionType::Unicode("❌".into()))
        .await?;

    let reaction = confirm
        .await_reaction(ctx.serenity_context().shard.clone())
        .author_id(ctx.author().id)
        .timeout(Duration::from_secs(30))
        .filter(|r| matches!(&r.emoji, ReactionType::Unicode(e) if e == "✅" || e == "❌"))
        .await;

    let confirmed = match &reaction {
        Some(r) => matches!(&r.emoji, ReactionType::Unicode(e) if e == "✅"),
        None => {
            cancel(ctx, confirm, "❌ Nuke cancelled (timeout).").await?;
            return Ok(());
        }
    };
    if !confirmed {
        cancel(ctx, confirm, "❌ Nuke cancelled.").await?;
        return Ok(());
    }

    confirm.delete(ctx).await?;

    // Bulk delete only works for messages less than 14 days old, at most 100 at a time.
    let fourteen_days_ago = chrono::Utc::now() - chrono::Duration::days(14);
    let mut deleted = 0usize;
    for batch in to_delete.chunks(100) {
        let recent: Vec<MessageId> = batch
            .iter()
            .filter(|m| *m.timestamp > fourteen_days_ago)
            .map(|m| m.id)
            .collect();
        if recent.len() == 1 {
            channel.delete_message(ctx, recent[0]).await?;
            deleted += 1;
        } else if recent.len() > 1 {
            channel.delete_messages(ctx, &recent).await?;
            deleted += recent.len();
        }
    }
    tracing::info!(
        "User {} nuked {deleted} messages from last {minutes} minutes in {channel}",
        ctx.author().name
    );

    let done = ctx
        .say(format!(
            "💥 Nuked {deleted} message{}!",
            plural(deleted as i64)
        ))
        .await?
        .into_message()
        .await?;
    delete_later(ctx.serenity_context(), done, Duration::from_secs(5));
    Ok(())
}

async fn cancel(ctx: Context<'_>, mut msg: Message, text: &str) -> Result<(), Error> {
    msg.edit(ctx, serenity::EditMessage::new().content(text))
        .await?;
    delete_later(ctx.serenity_context(), msg, Duration::from_secs(3));
    Ok(())
}

fn delete_later(ctx: &serenity::Context, msg: Message, delay: Duration) {
    let http = ctx.http.clone();
    tokio::spawn(async move {
        tokio::time::sleep(delay).await;
        let _ = msg.delete(&http).await;
    });
}

fn plural(n: i64) -> &'static str {
    if n != 1 { "s" } else { "" }
}

/// Roll a number between 1 and n (default 100).
#[poise::command(
    discard_spare_arguments,
    prefix_command,
    slash_command,
    install_context = "Guild|User",
    interaction_context = "Guild|BotDm|PrivateChannel"
)]
async fn roll(ctx: Context<'_>, n: Option<i64>) -> Result<(), Error> {
    let n = n.unwrap_or(100);
    if n < 1 {
        // random.randint(1, n) raises ValueError for n < 1.
        return Err(ArgsError(format!("empty range for roll: 1..={n}")).into());
    }
    let roll = rand::rng().random_range(1..=n);
    let name = display_name(ctx).await;
    ctx.say(roll_message(&name, roll)).await?;
    Ok(())
}

fn roll_message(name: &str, roll: i64) -> String {
    if roll == 1 {
        format!("🎲 {name} rolled a {roll}! Get Fucked!")
    } else {
        format!("🎲 {name} rolled a {roll}!")
    }
}

/// The author's server nickname when there is one, else their global display name.
async fn display_name(ctx: Context<'_>) -> String {
    match ctx.author_member().await {
        Some(member) => member.display_name().to_string(),
        None => ctx.author().display_name().to_string(),
    }
}

/// Get the current time in Vietnam
#[poise::command(discard_spare_arguments, prefix_command)]
async fn vietnam(ctx: Context<'_>) -> Result<(), Error> {
    ctx.say(timezone_time(chrono_tz::Asia::Ho_Chi_Minh, "Vietnam"))
        .await?;
    Ok(())
}

/// Get the current time in India
#[poise::command(discard_spare_arguments, prefix_command)]
async fn india(ctx: Context<'_>) -> Result<(), Error> {
    ctx.say(timezone_time(chrono_tz::Asia::Kolkata, "India"))
        .await?;
    Ok(())
}

/// Get the current time in Japan
#[poise::command(discard_spare_arguments, prefix_command)]
async fn japan(ctx: Context<'_>) -> Result<(), Error> {
    ctx.say(timezone_time(chrono_tz::Asia::Tokyo, "Japan"))
        .await?;
    Ok(())
}

fn timezone_time(tz: chrono_tz::Tz, country: &str) -> String {
    let now = tz.from_utc_datetime(&chrono::Utc::now().naive_utc());
    format!(
        "The current datetime in {country} is: {}",
        now.format("%m-%d %H:%M:%S")
    )
}

/// Get a user's profile picture.
#[poise::command(discard_spare_arguments, prefix_command)]
async fn pfp(ctx: Context<'_>, user: User) -> Result<(), Error> {
    ctx.say(display_avatar_url(&user)).await?;
    Ok(())
}

/// The URL discord.py's `User.display_avatar.url` produces.
fn display_avatar_url(user: &User) -> String {
    const BASE: &str = "https://cdn.discordapp.com";
    match &user.avatar {
        Some(hash) => {
            let hash = hash.to_string();
            let ext = if hash.starts_with("a_") { "gif" } else { "png" };
            format!("{BASE}/avatars/{}/{hash}.{ext}?size=1024", user.id)
        }
        None => {
            let index = match user.discriminator {
                None => (user.id.get() >> 22) % 6,
                Some(d) => u64::from(d.get()) % 5,
            };
            format!("{BASE}/embed/avatars/{index}.png")
        }
    }
}

mod ben_cmd {
    // poise's prefix parser for a `#[rest]` argument expands to an unreachable branch.
    #![allow(unreachable_code)]
    use super::*;

    /// determines if ben is working or not given a day in the future
    #[poise::command(
        prefix_command,
        slash_command,
        install_context = "Guild|User",
        interaction_context = "Guild|BotDm|PrivateChannel"
    )]
    pub async fn ben(ctx: Context<'_>, #[rest] content: String) -> Result<(), Error> {
        ctx.say(ben_message(&content, chrono::Local::now())).await?;
        Ok(())
    }
}
use ben_cmd::ben;

/// Ben works a 14-day cycle: 7 days on, then 7 days off, anchored on a day
/// he was working (June 22, 2026).
fn ben_message<Tz: TimeZone>(content: &str, now: chrono::DateTime<Tz>) -> String
where
    Tz::Offset: Copy,
{
    let start = NaiveDate::from_ymd_opt(2026, 6, 22).expect("valid date");
    let Some(input) = parse_day(content, now) else {
        return format!("Could not parse input date: {content}");
    };

    let days_diff = (input - start).num_days();
    let cycle_day = days_diff.rem_euclid(14);
    let status = if cycle_day < 7 { "working" } else { "off" };

    let mut explanation = format!("On {}, they are {status}. ", input.format("%A, %B %d, %Y"));
    if cycle_day == 13 {
        explanation.push_str("But, this is their last day off (Sunday) before returning to work.");
    }
    explanation
}

/// Parse a free-text day the way the Python bot's parsedatetime did for the
/// inputs people actually type: "tomorrow", "next friday", "in 3 weeks",
/// "dec 25", "12/25/2026", ...
fn parse_day<Tz: TimeZone>(content: &str, now: chrono::DateTime<Tz>) -> Option<NaiveDate>
where
    Tz::Offset: Copy,
{
    let lower = content.trim().to_lowercase();
    // interim has no "in <duration>" form; "in 3 weeks" means "3 weeks".
    let text = lower.strip_prefix("in ").unwrap_or(&lower);
    let text = text
        .strip_prefix("a ")
        .map(|rest| format!("1 {rest}"))
        .unwrap_or_else(|| text.to_string());
    let today = now.date_naive();
    let date = interim::parse_date_string(&text, now, interim::Dialect::Us)
        .ok()?
        .date_naive();

    // parsedatetime rolls a month/day without a year that is already past to
    // next year ("jan 1" in November means next January).
    if date < today && names_calendar_date(&text) && !has_year(&text) {
        return date.with_year(date.year() + 1);
    }
    Some(date)
}

/// A month name ("dec 25") or a numeric month/day ("12/25").
fn names_calendar_date(text: &str) -> bool {
    const MONTHS: [&str; 12] = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .any(|w| MONTHS.iter().any(|m| w.starts_with(m)))
        || text.contains('/')
}

fn has_year(text: &str) -> bool {
    text.split(|c: char| !c.is_ascii_digit())
        .any(|d| d.len() == 4)
}

/// `Some(response)` when `target` appears as a whole-word phrase in `content`
/// and none of the `exclusions` do (case-insensitive).
fn call_and_response<'r>(
    content: &str,
    target: &str,
    exclusions: &[&str],
    response: &'r str,
) -> Option<&'r str> {
    let lower = content.to_lowercase();
    let words: Vec<&str> = lower.split_whitespace().collect();
    let has_phrase = |phrase: &str| {
        let phrase: Vec<&str> = phrase.split_whitespace().collect();
        !phrase.is_empty() && words.windows(phrase.len()).any(|w| w == phrase.as_slice())
    };
    let target = target.to_lowercase();
    if !has_phrase(&target) {
        return None;
    }
    if exclusions.iter().any(|ex| has_phrase(&ex.to_lowercase())) {
        return None;
    }
    Some(response)
}

/// Up to `limit` most recent messages in the channel, newest first.
async fn history(
    ctx: Context<'_>,
    channel: serenity::ChannelId,
    limit: usize,
) -> Result<Vec<Message>, Error> {
    let mut out: Vec<Message> = Vec::new();
    while out.len() < limit {
        let want = (limit - out.len()).min(100) as u8;
        let mut req = GetMessages::new().limit(want);
        if let Some(last) = out.last() {
            req = req.before(last.id);
        }
        let batch = channel.messages(ctx, req).await?;
        let done = batch.len() < want as usize;
        out.extend(batch);
        if done {
            break;
        }
    }
    Ok(out)
}

/// IDs of every message after `after` in the channel.
async fn history_after(
    ctx: Context<'_>,
    channel: serenity::ChannelId,
    after: MessageId,
) -> Result<Vec<MessageId>, Error> {
    let mut out = Vec::new();
    let mut cursor = after;
    loop {
        let batch = channel
            .messages(ctx, GetMessages::new().after(cursor).limit(100))
            .await?;
        if batch.is_empty() {
            break;
        }
        let full = batch.len() == 100;
        cursor = batch.iter().map(|m| m.id).max().unwrap_or(cursor);
        out.extend(batch.into_iter().map(|m| m.id));
        if !full {
            break;
        }
    }
    Ok(out)
}

/// Delete messages: one at a time for a single message, else bulk-delete in batches of 100.
async fn delete_ids(
    ctx: Context<'_>,
    channel: serenity::ChannelId,
    ids: &[MessageId],
) -> Result<(), Error> {
    for batch in ids.chunks(100) {
        if batch.len() == 1 {
            channel.delete_message(ctx, batch[0]).await?;
        } else {
            channel.delete_messages(ctx, batch).await?;
        }
    }
    Ok(())
}

fn boxed_http_status(e: &Error) -> Option<u16> {
    e.downcast_ref::<serenity::Error>().and_then(http_status)
}

fn http_status(e: &serenity::Error) -> Option<u16> {
    match e {
        serenity::Error::Http(serenity::HttpError::UnsuccessfulRequest(resp)) => {
            Some(resp.status_code.as_u16())
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slice_matches_python() {
        let w = ["a", "b", "c"];
        assert_eq!(py_slice_from(&w, 0), &["a", "b", "c"]);
        assert_eq!(py_slice_from(&w, 1), &["b", "c"]);
        assert_eq!(py_slice_from(&w, 5), &[] as &[&str]);
        assert_eq!(py_slice_from(&w, -1), &["c"]);
        assert_eq!(py_slice_from(&w, -10), &["a", "b", "c"]);
    }

    #[test]
    fn buy_the_dip() {
        assert_eq!(
            call_and_response(
                "we should BUY the dip",
                "buy the dip",
                &["buy the dip with"],
                "with what?"
            ),
            Some("with what?")
        );
        assert_eq!(
            call_and_response(
                "buy the dip with savings",
                "buy the dip",
                &["buy the dip with"],
                "with what?"
            ),
            None
        );
        assert_eq!(
            call_and_response(
                "buy the dipping sauce",
                "buy the dip",
                &["buy the dip with"],
                "with what?"
            ),
            None
        );
        assert_eq!(call_and_response("hello", "buy the dip", &[], "x"), None);
    }

    #[test]
    fn roll_text() {
        assert_eq!(roll_message("bob", 1), "🎲 bob rolled a 1! Get Fucked!");
        assert_eq!(roll_message("bob", 42), "🎲 bob rolled a 42!");
    }

    #[test]
    fn ben_cycle() {
        let now = chrono::Utc
            .with_ymd_and_hms(2026, 11, 29, 12, 0, 0)
            .unwrap();
        // The anchor day is a working day.
        assert_eq!(
            ben_message("June 22, 2026", now),
            "On Monday, June 22, 2026, they are working. "
        );
        // 7 days later is the first day off.
        assert_eq!(
            ben_message("June 29, 2026", now),
            "On Monday, June 29, 2026, they are off. "
        );
        // Day 13 of the cycle is the last day off.
        assert_eq!(
            ben_message("July 5, 2026", now),
            "On Sunday, July 05, 2026, they are off. But, this is their last day off (Sunday) before returning to work."
        );
        // Dates before the anchor wrap around like Python's modulo.
        assert_eq!(
            ben_message("June 21, 2026", now),
            "On Sunday, June 21, 2026, they are off. But, this is their last day off (Sunday) before returning to work."
        );
        // Relative dates parse against `now` (Nov 30 is 161 days in: cycle day 7, off).
        assert_eq!(
            ben_message("tomorrow", now),
            "On Monday, November 30, 2026, they are off. "
        );
        assert!(ben_message("next friday", now).starts_with("On Friday, December 04, 2026"));
        assert_eq!(
            ben_message("blorp", now),
            "Could not parse input date: blorp"
        );
    }

    #[test]
    fn timezone_format() {
        let s = timezone_time(chrono_tz::Asia::Tokyo, "Japan");
        assert!(s.starts_with("The current datetime in Japan is: "));
        assert_eq!(
            s.len(),
            "The current datetime in Japan is: ".len() + "11-29 12:00:00".len()
        );
    }

    #[test]
    fn avatar_urls() {
        let mut user = User::default();
        user.id = serenity::UserId::new(80351110224678912);
        user.discriminator = None;
        assert_eq!(
            display_avatar_url(&user),
            format!(
                "https://cdn.discordapp.com/embed/avatars/{}.png",
                (80351110224678912u64 >> 22) % 6
            )
        );
        user.discriminator = std::num::NonZeroU16::new(1337);
        assert_eq!(
            display_avatar_url(&user),
            "https://cdn.discordapp.com/embed/avatars/2.png"
        );
        user.avatar = Some("a_1269e74af4df7417b13759eae50c83dc".parse().unwrap());
        assert_eq!(
            display_avatar_url(&user),
            "https://cdn.discordapp.com/avatars/80351110224678912/a_1269e74af4df7417b13759eae50c83dc.gif?size=1024"
        );
        user.avatar = Some("1269e74af4df7417b13759eae50c83dc".parse().unwrap());
        assert!(
            display_avatar_url(&user).ends_with("1269e74af4df7417b13759eae50c83dc.png?size=1024")
        );
    }

    #[test]
    fn plurals() {
        assert_eq!(plural(1), "");
        assert_eq!(plural(0), "s");
        assert_eq!(plural(5), "s");
    }

    /// Expected dates are what the Python bot's parsedatetime returned for the
    /// same input with the same "now" (2026-11-29 12:00).
    #[test]
    fn parse_day_matches_parsedatetime() {
        let now = chrono::Utc
            .with_ymd_and_hms(2026, 11, 29, 12, 0, 0)
            .unwrap();
        let cases = [
            ("tomorrow", "2026-11-30"),
            ("next friday", "2026-12-04"),
            ("friday", "2026-12-04"),
            ("monday", "2026-11-30"),
            ("dec 25", "2026-12-25"),
            ("December 25, 2026", "2026-12-25"),
            ("12/25/2026", "2026-12-25"),
            ("in 3 weeks", "2026-12-20"),
            ("3 weeks", "2026-12-20"),
            ("next week", "2026-12-06"),
            ("2 days", "2026-12-01"),
            ("today", "2026-11-29"),
            ("jan 1", "2027-01-01"),
            ("yesterday", "2026-11-28"),
            ("last friday", "2026-11-27"),
            ("3 days ago", "2026-11-26"),
            ("12/25", "2026-12-25"),
            ("11/1", "2027-11-01"),
            ("nov 1", "2027-11-01"),
            ("nov 29", "2026-11-29"),
            ("nov 28", "2027-11-28"),
            ("in 2 days", "2026-12-01"),
            ("in a week", "2026-12-06"),
            ("june 22", "2027-06-22"),
            ("June 22, 2026", "2026-06-22"),
        ];
        for (input, want) in cases {
            assert_eq!(
                parse_day(input, now).map(|d| d.to_string()).as_deref(),
                Some(want),
                "input {input:?}"
            );
        }
        assert_eq!(parse_day("blorp", now), None);
    }
}
