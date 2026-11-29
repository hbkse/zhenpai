//! Draft scheduling (port of cogs/draft_scheduling).
//!
//! Collects availability, nags non-responders, proposes a slot when everyone
//! who responded can make it, and hands the decision to the organizer.

mod constants;
mod db;
mod embeds;
mod logic;
mod views;

use std::collections::{HashMap, HashSet};

use chrono::{Duration, NaiveDate, NaiveDateTime};
use poise::serenity_prelude as serenity;

use crate::bot::{Command, Context, Data, Error};
use constants::*;
use db::DraftSession;

pub fn commands() -> Vec<Command> {
    vec![draft()]
}

pub async fn on_event(
    ctx: &serenity::Context,
    event: &serenity::FullEvent,
    data: &Data,
) -> Result<(), Error> {
    if let serenity::FullEvent::InteractionCreate { interaction } = event {
        match interaction {
            serenity::Interaction::Component(c) if c.data.custom_id.starts_with(views::PREFIX) => {
                views::handle_component(ctx, data, c).await?
            }
            serenity::Interaction::Modal(m) if m.data.custom_id.starts_with(views::PREFIX) => {
                views::handle_modal(ctx, m).await?
            }
            _ => {}
        }
    }
    Ok(())
}

pub async fn start(ctx: &serenity::Context, data: &Data) {
    let ctx = ctx.clone();
    let data = data.clone();
    tokio::spawn(async move {
        tracing::info!("Starting {} update loop", module_path!());
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(
            POLLING_INTERVAL_MINUTES * 60,
        ));
        loop {
            interval.tick().await;
            if let Err(e) = tick(&ctx, &data).await {
                tracing::error!("Error in draft scheduling tick: {e}");
            }
            views::prune_expired_pickers();
        }
    });
}

// ---------- Discord lookups ----------

struct MemberInfo {
    id: i64,
    name: String,
    bot: bool,
    roles: Vec<serenity::RoleId>,
}

/// Every member of the guild: from the cache when it's complete, otherwise
/// over HTTP. None if the bot can't see the guild.
async fn guild_members(
    ctx: &serenity::Context,
    guild_id: serenity::GuildId,
) -> Option<Vec<MemberInfo>> {
    let info = |m: &serenity::Member| MemberInfo {
        id: m.user.id.get() as i64,
        name: m.display_name().to_string(),
        bot: m.user.bot,
        roles: m.roles.clone(),
    };
    if let Some(guild) = ctx.cache.guild(guild_id)
        && guild.members.len() as u64 >= guild.member_count
    {
        return Some(guild.members.values().map(info).collect());
    }
    let mut all = Vec::new();
    let mut after = None;
    loop {
        let page = match guild_id.members(&ctx.http, Some(1000), after).await {
            Ok(page) => page,
            Err(e) => {
                tracing::warn!("could not list members of guild {guild_id}: {e}");
                return None;
            }
        };
        after = page.last().map(|m| m.user.id);
        let full = page.len() == 1000;
        all.extend(page.iter().map(info));
        if !full {
            break;
        }
    }
    Some(all)
}

async fn role_exists(
    ctx: &serenity::Context,
    guild_id: serenity::GuildId,
    role_id: serenity::RoleId,
) -> bool {
    if let Some(guild) = ctx.cache.guild(guild_id) {
        return guild.roles.contains_key(&role_id);
    }
    guild_id
        .roles(&ctx.http)
        .await
        .is_ok_and(|roles| roles.contains_key(&role_id))
}

/// Non-bot members with the session's role (Python `role.members`, minus bots).
/// Empty if the guild or role is gone. Also returns every member's display name.
async fn role_humans(
    ctx: &serenity::Context,
    session: &DraftSession,
) -> (Vec<MemberInfo>, HashMap<i64, String>) {
    let guild_id = serenity::GuildId::new(session.guild_id as u64);
    let role_id = serenity::RoleId::new(session.role_id as u64);
    let Some(members) = guild_members(ctx, guild_id).await else {
        return (vec![], HashMap::new());
    };
    let names = members.iter().map(|m| (m.id, m.name.clone())).collect();
    if !role_exists(ctx, guild_id, role_id).await {
        return (vec![], names);
    }
    let everyone = role_id.get() == guild_id.get();
    let humans = members
        .into_iter()
        .filter(|m| !m.bot && (everyone || m.roles.contains(&role_id)))
        .collect();
    (humans, names)
}

async fn non_responders(
    ctx: &serenity::Context,
    data: &Data,
    session: &DraftSession,
) -> Result<(Vec<MemberInfo>, HashMap<i64, String>), Error> {
    let (humans, names) = role_humans(ctx, session).await;
    if humans.is_empty() {
        return Ok((vec![], names));
    }
    let responded: HashSet<i64> = db::get_responses(&data.pool, session.id)
        .await?
        .iter()
        .map(|r| r.user_id)
        .collect();
    Ok((
        humans
            .into_iter()
            .filter(|m| !responded.contains(&m.id))
            .collect(),
        names,
    ))
}

fn channel(session: &DraftSession) -> serenity::ChannelId {
    serenity::ChannelId::new(session.channel_id as u64)
}

fn is_forbidden(e: &serenity::Error) -> bool {
    matches!(e, serenity::Error::Http(serenity::HttpError::UnsuccessfulRequest(r))
        if r.status_code == serenity::StatusCode::FORBIDDEN)
}

fn user_mentions() -> serenity::CreateAllowedMentions {
    serenity::CreateAllowedMentions::new().all_users(true)
}

// ---------- commands ----------

async fn ephemeral(ctx: Context<'_>, text: impl Into<String>) -> Result<(), Error> {
    ctx.send(poise::CreateReply::default().content(text).ephemeral(true))
        .await?;
    Ok(())
}

fn ids(ctx: Context<'_>) -> Option<(i64, i64)> {
    Some((ctx.guild_id()?.get() as i64, ctx.channel_id().get() as i64))
}

async fn session_autocomplete(
    ctx: Context<'_>,
    partial: &str,
) -> serenity::CreateAutocompleteResponse {
    let mut choices = Vec::new();
    if let Some((guild_id, channel_id)) = ids(ctx) {
        let sessions =
            db::get_sessions_in_channel(&ctx.data().pool, guild_id, channel_id, ACTIVE_STATUSES)
                .await
                .unwrap_or_default();
        let current = partial.to_lowercase();
        for s in sessions {
            let days = s
                .candidate_days
                .iter()
                .map(|d| fmt_day(*d))
                .collect::<Vec<_>>()
                .join(", ");
            let label = format!("{} ({days})", s.name);
            if label.to_lowercase().contains(&current) {
                choices.push(serenity::AutocompleteChoice::new(
                    embeds::truncate(&label, 100),
                    s.id.to_string(),
                ));
            }
        }
    }
    choices.truncate(25);
    serenity::CreateAutocompleteResponse::new().set_choices(choices)
}

/// Find the targeted session, replying with an error if it's ambiguous or missing.
async fn resolve_session(
    ctx: Context<'_>,
    draft: Option<&str>,
    statuses: &[&str],
) -> Result<Option<DraftSession>, Error> {
    let Some((guild_id, channel_id)) = ids(ctx) else {
        return Ok(None);
    };
    let sessions =
        db::get_sessions_in_channel(&ctx.data().pool, guild_id, channel_id, statuses).await?;
    if sessions.is_empty() {
        ephemeral(ctx, "No active draft in this channel.").await?;
        return Ok(None);
    }
    let names = || {
        sessions
            .iter()
            .map(|s| s.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    if let Some(draft) = draft {
        return match logic::match_session(&sessions, draft, |s| s.id, |s| s.name.as_str()) {
            Some(s) => Ok(Some(s.clone())),
            None => {
                ephemeral(
                    ctx,
                    format!("No draft here matches '{draft}'. Active: {}", names()),
                )
                .await?;
                Ok(None)
            }
        };
    }
    if sessions.len() > 1 {
        ephemeral(
            ctx,
            format!(
                "Multiple drafts are active here: {}. Use the `draft` option to say which one.",
                names()
            ),
        )
        .await?;
        return Ok(None);
    }
    Ok(sessions.into_iter().next())
}

async fn can_manage(ctx: Context<'_>, session: &DraftSession) -> bool {
    let user_id = ctx.author().id.get();
    if user_id == session.organizer_id as u64 || user_id == ctx.data().config.owner_id {
        return true;
    }
    let Some(guild_id) = ctx.guild_id() else {
        return false;
    };
    let from_cache = ctx.cache().guild(guild_id).and_then(|g| {
        let member = g.members.get(&ctx.author().id)?;
        #[allow(deprecated)]
        Some(g.member_permissions(member).manage_guild())
    });
    if let Some(allowed) = from_cache {
        return allowed;
    }
    match ctx {
        poise::Context::Application(actx) => actx
            .interaction
            .member
            .as_ref()
            .and_then(|m| m.permissions)
            .is_some_and(|p| p.manage_guild()),
        poise::Context::Prefix(_) => false,
    }
}

/// Draft scheduling
#[poise::command(
    slash_command,
    guild_only,
    subcommands("schedule", "status", "pick", "cancel"),
    subcommand_required
)]
pub async fn draft(_ctx: Context<'_>) -> Result<(), Error> {
    Ok(())
}

/// Kick off scheduling for a draft
#[poise::command(slash_command, guild_only)]
#[allow(clippy::too_many_arguments)]
async fn schedule(
    ctx: Context<'_>,
    #[description = "Display name for this draft"]
    #[min_length = 1]
    #[max_length = 60]
    name: String,
    #[description = "Role to ping for this draft"] role: serenity::Role,
    #[description = "Comma-separated dates, e.g. 7/17,7/18,7/19 (max 4)"] dates: String,
    #[description = "How long to collect availability before deciding (default 72h)"]
    #[min = 1]
    #[max = 336]
    deadline_hours: Option<i64>,
    #[description = "Earliest selectable start time, 24h clock (default 12 = noon)"]
    #[min = 0]
    #[max = 23]
    hour_start: Option<i32>,
    #[description = "Latest selectable start time, 24h clock (default 22 = 10 PM)"]
    #[min = 0]
    #[max = 23]
    hour_end: Option<i32>,
) -> Result<(), Error> {
    let Some((guild_id, channel_id)) = ids(ctx) else {
        return ephemeral(ctx, "This only works in a server.").await;
    };

    let Some(candidate_days) = logic::parse_dates(&dates, local_today()) else {
        return ephemeral(
            ctx,
            "I couldn't parse those dates. Use comma-separated month/day, e.g. `7/17,7/18,7/19`.",
        )
        .await;
    };
    if candidate_days.len() > MAX_CANDIDATE_DAYS {
        return ephemeral(
            ctx,
            format!("Max {MAX_CANDIDATE_DAYS} candidate days (Discord component limits)."),
        )
        .await;
    }

    let h_start = hour_start.unwrap_or(DEFAULT_HOUR_START);
    let h_end = hour_end.unwrap_or(DEFAULT_HOUR_END);
    if h_end < h_start {
        return ephemeral(ctx, "hour_end must be >= hour_start.").await;
    }

    let trimmed = name.trim();
    let session_name = if trimmed.is_empty() {
        DEFAULT_SESSION_NAME
    } else {
        trimmed
    };

    let now = utcnow();
    let deadline = clamp_deadline(
        now,
        deadline_hours.unwrap_or(DEFAULT_DEADLINE_HOURS),
        &candidate_days,
        h_start,
    );

    ctx.defer_ephemeral().await?;
    let data = ctx.data();
    let session_id = db::create_session(
        &data.pool,
        guild_id,
        channel_id,
        ctx.author().id.get() as i64,
        role.id.get() as i64,
        session_name,
        &candidate_days,
        h_start,
        h_end,
        deadline,
    )
    .await?;
    let session = db::get_session(&data.pool, session_id)
        .await?
        .ok_or("session vanished after insert")?;

    let (humans, _) = role_humans(ctx.serenity_context(), &session).await;
    let embed = embeds::announcement_embed(&session, &[], Some(humans.len()));
    let message = ctx
        .channel_id()
        .send_message(
            ctx,
            serenity::CreateMessage::new()
                .content(format!(
                    "<@&{}> time to schedule **{}**!",
                    role.id, session.name
                ))
                .embed(embed)
                .components(views::announcement_components(session_id))
                .allowed_mentions(serenity::CreateAllowedMentions::new().all_roles(true)),
        )
        .await?;
    db::set_announcement_message(&data.pool, session_id, message.id.get() as i64).await?;

    ephemeral(
        ctx,
        format!(
            "Scheduling kicked off for **{}**. Deciding {}.",
            session.name,
            discord_timestamp(deadline, 'R')
        ),
    )
    .await
}

/// Deadline = now + hours, but never later than 3h before the earliest
/// possible slot (and never sooner than an hour from now).
fn clamp_deadline(
    now: NaiveDateTime,
    hours: i64,
    candidate_days: &[NaiveDate],
    hour_start: i32,
) -> NaiveDateTime {
    let deadline = now + Duration::hours(hours);
    let earliest_day = *candidate_days
        .iter()
        .min()
        .expect("at least one candidate day");
    let latest_sane = local_slot_to_utc(earliest_day, hour_start) - Duration::hours(3);
    if deadline > latest_sane {
        latest_sane.max(now + Duration::hours(1))
    } else {
        deadline
    }
}

/// Show everyone's current responses for a draft
#[poise::command(slash_command, guild_only)]
async fn status(
    ctx: Context<'_>,
    #[description = "Which draft (leave blank if only one is active here)"]
    #[autocomplete = "session_autocomplete"]
    draft: Option<String>,
) -> Result<(), Error> {
    let Some(session) = resolve_session(ctx, draft.as_deref(), ACTIVE_STATUSES).await? else {
        return Ok(());
    };
    let data = ctx.data();
    let responses = db::get_responses(&data.pool, session.id).await?;
    let (pending, names) = non_responders(ctx.serenity_context(), data, &session).await?;
    let pending_names: Vec<String> = pending.into_iter().map(|m| m.name).collect();
    let embed = embeds::grid_embed(&session, &responses, &pending_names, &names);
    ctx.send(poise::CreateReply::default().embed(embed).ephemeral(true))
        .await?;
    Ok(())
}

/// (Organizer) Manually lock in a slot for a draft
#[poise::command(slash_command, guild_only)]
async fn pick(
    ctx: Context<'_>,
    #[description = "One of the candidate dates, e.g. 7/17 or fri"] day: String,
    #[description = "Start hour, 24h clock, e.g. 20"]
    #[min = 0]
    #[max = 23]
    hour: i32,
    #[description = "Which draft (leave blank if only one is active here)"]
    #[autocomplete = "session_autocomplete"]
    draft: Option<String>,
) -> Result<(), Error> {
    let Some(session) =
        resolve_session(ctx, draft.as_deref(), &["collecting", "needs_organizer"]).await?
    else {
        return Ok(());
    };
    if !can_manage(ctx, &session).await {
        return ephemeral(ctx, "Only the organizer (or a server manager) can do that.").await;
    }
    let Some(matched) = logic::match_candidate_day(&session.candidate_days, &day) else {
        let options = session
            .candidate_days
            .iter()
            .map(|d| fmt_day(*d))
            .collect::<Vec<_>>()
            .join(", ");
        return ephemeral(
            ctx,
            format!("That doesn't match a candidate day. Options: {options}"),
        )
        .await;
    };
    ephemeral(
        ctx,
        format!("Locking in **{} {}**.", fmt_day(matched), fmt_hour(hour)),
    )
    .await?;
    finalize(
        ctx.serenity_context(),
        ctx.data(),
        &session,
        matched,
        hour,
        false,
    )
    .await
}

/// (Organizer) Cancel a draft entirely
#[poise::command(slash_command, guild_only)]
async fn cancel(
    ctx: Context<'_>,
    #[description = "Which draft (leave blank if only one is active here)"]
    #[autocomplete = "session_autocomplete"]
    draft: Option<String>,
) -> Result<(), Error> {
    let Some(session) = resolve_session(ctx, draft.as_deref(), ACTIVE_STATUSES).await? else {
        return Ok(());
    };
    if !can_manage(ctx, &session).await {
        return ephemeral(ctx, "Only the organizer (or a server manager) can do that.").await;
    }
    ephemeral(ctx, format!("Cancelled **{}**.", session.name)).await?;
    cancel_session(ctx.serenity_context(), ctx.data(), &session, true).await
}

// ---------- decision + finalize ----------

/// At the deadline, or early once everyone in the role has responded. Never
/// announces on its own: proposes a slot (if one works for every responder and
/// enough are in) and waits for the organizer to confirm.
async fn run_decision(
    ctx: &serenity::Context,
    data: &Data,
    session: &DraftSession,
) -> Result<(), Error> {
    let responses = db::get_responses(&data.pool, session.id).await?;
    let (responders, grid) = logic::build_grid(&responses);
    let responder_count = responders.len();
    let proposed = logic::proposed_slot(responder_count, &grid);
    let universal = grid
        .values()
        .filter(|users| users.len() == responder_count)
        .count();

    tracing::info!(
        "Session {}: handing to organizer ({} responders, {} universal slots, proposed={:?})",
        session.id,
        responder_count,
        universal,
        proposed
    );
    db::set_status(&data.pool, session.id, "needs_organizer").await?;
    send_organizer_summary(
        ctx,
        data,
        session,
        &responses,
        &grid,
        responder_count,
        proposed,
    )
    .await
}

/// After every response: if everyone in the role has now responded, don't wait
/// for the deadline.
pub(super) async fn maybe_decide_early(
    ctx: &serenity::Context,
    data: &Data,
    session_id: i32,
) -> Result<(), Error> {
    let Some(session) = db::get_session(&data.pool, session_id).await? else {
        return Ok(());
    };
    if session.status != "collecting" {
        return Ok(());
    }
    let (humans, _) = role_humans(ctx, &session).await;
    if humans.is_empty() {
        return Ok(());
    }
    let responded: HashSet<i64> = db::get_responses(&data.pool, session.id)
        .await?
        .iter()
        .map(|r| r.user_id)
        .collect();
    if humans.iter().any(|m| !responded.contains(&m.id)) {
        return Ok(());
    }
    tracing::info!("Session {}: everyone responded, deciding early", session.id);
    run_decision(ctx, data, &session).await
}

pub(super) async fn finalize(
    ctx: &serenity::Context,
    data: &Data,
    session: &DraftSession,
    day: NaiveDate,
    hour: i32,
    auto: bool,
) -> Result<(), Error> {
    let responses = db::get_responses(&data.pool, session.id).await?;
    let day_iso = day.format("%Y-%m-%d").to_string();
    let attendees = logic::attendees(&responses, &day_iso, hour);

    let slot_utc = local_slot_to_utc(day, hour);
    db::set_picked(&data.pool, session.id, slot_utc).await?;
    disable_announcement_buttons(ctx, session).await;

    let mentions = if attendees.is_empty() {
        "(nobody?!)".to_string()
    } else {
        attendees
            .iter()
            .map(|u| format!("<@{u}>"))
            .collect::<Vec<_>>()
            .join(" ")
    };
    let how = if auto {
        "Everyone who responded can make it"
    } else {
        "The organizer picked"
    };
    channel(session)
        .send_message(
            ctx,
            serenity::CreateMessage::new()
                .content(format!(
                    "**{} locked in: {}**\n{how} — see you there: {mentions}",
                    session.name,
                    discord_timestamp(slot_utc, 'F')
                ))
                .allowed_mentions(user_mentions()),
        )
        .await?;

    create_scheduled_event(ctx, session, slot_utc).await;
    Ok(())
}

pub(super) async fn cancel_session(
    ctx: &serenity::Context,
    data: &Data,
    session: &DraftSession,
    announce: bool,
) -> Result<(), Error> {
    db::set_status(&data.pool, session.id, "cancelled").await?;
    disable_announcement_buttons(ctx, session).await;
    if announce {
        channel(session)
            .say(
                ctx,
                format!(
                    "**{}** is off — scheduling was cancelled. See you next time!",
                    session.name
                ),
            )
            .await?;
    }
    Ok(())
}

/// The organizer prompt text: (lead, ask).
fn organizer_prompt(
    non_responder_count: usize,
    responder_count: usize,
    proposed: Option<&(String, i32)>,
) -> (String, String) {
    let lead = if non_responder_count == 0 {
        "All responses are in".to_string()
    } else {
        format!("Deadline hit ({non_responder_count} never responded)")
    };
    let ask = if let Some((day_iso, hour)) = proposed {
        let day = NaiveDate::parse_from_str(day_iso, "%Y-%m-%d")
            .map(fmt_day)
            .unwrap_or_else(|_| day_iso.clone());
        format!(
            "**{day} {}** works for all {responder_count} responders. Confirm below to announce it and create the event, pick a different slot, or cancel the week.",
            fmt_hour(*hour)
        )
    } else if responder_count < MIN_PLAYERS {
        format!(
            "No slot to propose: only **{responder_count}** people are in (need {MIN_PLAYERS}). Pick a slot anyway, or cancel the week."
        )
    } else {
        "No slot to propose: no single time works for everyone who responded. Pick a slot below, or cancel the week."
            .to_string()
    };
    (lead, ask)
}

/// Quick-pick dropdown: the top 25 slots by attendance, as (label, value).
fn slot_options(grid: &logic::Grid) -> Vec<(String, String)> {
    logic::ranked_slots(grid)
        .into_iter()
        .take(25)
        .map(|((day_iso, hour), users)| {
            let day = NaiveDate::parse_from_str(day_iso, "%Y-%m-%d")
                .map(fmt_day)
                .unwrap_or_else(|_| day_iso.clone());
            (
                format!("{day} {} — {} in", fmt_hour(*hour), users.len()),
                format!("{day_iso}|{hour}"),
            )
        })
        .collect()
}

async fn send_organizer_summary(
    ctx: &serenity::Context,
    data: &Data,
    session: &DraftSession,
    responses: &[db::DraftResponse],
    grid: &logic::Grid,
    responder_count: usize,
    proposed: Option<logic::Slot>,
) -> Result<(), Error> {
    let organizer_id = serenity::UserId::new(session.organizer_id as u64);
    let organizer = match organizer_id.to_user(ctx).await {
        Ok(user) => user,
        Err(e) => {
            tracing::warn!(
                "Session {}: could not find organizer {}: {e}",
                session.id,
                session.organizer_id
            );
            return Ok(());
        }
    };

    let (pending, names) = non_responders(ctx, data, session).await?;
    let (lead, ask) = organizer_prompt(pending.len(), responder_count, proposed.as_ref());
    let pending_names: Vec<String> = pending.into_iter().map(|m| m.name).collect();
    let embed = embeds::grid_embed(session, responses, &pending_names, &names);
    let components = views::organizer_components(session.id, slot_options(grid), proposed.as_ref());

    let dm = organizer
        .direct_message(
            ctx,
            serenity::CreateMessage::new()
                .content(format!(
                    "{lead} for **{}**. {ask}\n-# `/draft pick` in the channel also works, e.g. if this menu dies to a bot restart.",
                    session.name
                ))
                .embed(embed)
                .components(components),
        )
        .await;
    match dm {
        Ok(_) => Ok(()),
        Err(e) if is_forbidden(&e) => {
            channel(session)
                .send_message(
                    ctx,
                    serenity::CreateMessage::new()
                        .content(format!(
                            "<@{}> {lead} for **{}** and your DMs are closed — use `/draft status` and `/draft pick` here to lock in a slot.",
                            session.organizer_id, session.name
                        ))
                        .allowed_mentions(user_mentions()),
                )
                .await?;
            Ok(())
        }
        Err(e) => Err(e.into()),
    }
}

async fn create_scheduled_event(
    ctx: &serenity::Context,
    session: &DraftSession,
    slot_utc: NaiveDateTime,
) {
    let start = slot_utc.and_utc();
    if start <= chrono::Utc::now() {
        return;
    }
    let location = match channel(session).to_channel(ctx).await {
        Ok(serenity::Channel::Guild(c)) => format!("#{}", c.name),
        _ => "TBD".to_string(),
    };
    let (Ok(start_ts), Ok(end_ts)) = (
        serenity::Timestamp::from_unix_timestamp(start.timestamp()),
        serenity::Timestamp::from_unix_timestamp(
            (start + Duration::hours(DRAFT_LENGTH_HOURS)).timestamp(),
        ),
    ) else {
        return;
    };
    let event = serenity::CreateScheduledEvent::new(
        serenity::ScheduledEventType::External,
        &session.name,
        start_ts,
    )
    .end_time(end_ts)
    .location(location)
    .description("Scheduled by zhenpai draft scheduling.");
    match serenity::GuildId::new(session.guild_id as u64)
        .create_scheduled_event(ctx, event)
        .await
    {
        Ok(_) => {}
        Err(e) if is_forbidden(&e) => {
            tracing::warn!(
                "Session {}: missing Manage Events permission, skipping scheduled event",
                session.id
            )
        }
        Err(e) => tracing::warn!(
            "Session {}: failed to create scheduled event: {e}",
            session.id
        ),
    }
}

// ---------- reminders / polling ----------

async fn tick(ctx: &serenity::Context, data: &Data) -> Result<(), Error> {
    let now = utcnow();
    for session in db::get_sessions_by_status(&data.pool, &["collecting"]).await? {
        if now >= session.deadline {
            run_decision(ctx, data, &session).await?;
        } else {
            maybe_remind(ctx, data, &session, now).await?;
        }
    }
    for session in db::get_sessions_by_status(&data.pool, &["decided"]).await? {
        maybe_day_of_reminder(ctx, data, &session, now).await?;
    }
    Ok(())
}

/// Which reminder (if any) is due: 3 = public last call, 2/1 = DM rounds.
fn due_reminder(session: &DraftSession, now: NaiveDateTime) -> Option<i32> {
    let elapsed = now - session.created_at;
    let remaining = session.deadline - now;
    if session.reminder_stage < 3 && remaining <= Duration::hours(LAST_CALL_HOURS_BEFORE_DEADLINE) {
        Some(3)
    } else if session.reminder_stage < 2 && elapsed >= Duration::hours(SECOND_DM_HOURS) {
        Some(2)
    } else if session.reminder_stage < 1 && elapsed >= Duration::hours(FIRST_DM_HOURS) {
        Some(1)
    } else {
        None
    }
}

async fn maybe_remind(
    ctx: &serenity::Context,
    data: &Data,
    session: &DraftSession,
    now: NaiveDateTime,
) -> Result<(), Error> {
    let Some(stage) = due_reminder(session, now) else {
        return Ok(());
    };
    if stage == 3 {
        send_last_call(ctx, data, session).await?;
    } else {
        send_dm_reminders(ctx, data, session).await?;
    }
    db::set_reminder_stage(&data.pool, session.id, stage).await?;
    Ok(())
}

fn jump_url(session: &DraftSession) -> String {
    format!(
        "https://discord.com/channels/{}/{}/{}",
        session.guild_id,
        session.channel_id,
        session
            .announcement_message_id
            .map(|m| m.to_string())
            .unwrap_or_else(|| "None".into())
    )
}

async fn send_dm_reminders(
    ctx: &serenity::Context,
    data: &Data,
    session: &DraftSession,
) -> Result<(), Error> {
    let (members, _) = non_responders(ctx, data, session).await?;
    tracing::info!(
        "Session {}: DM reminding {} non-responders",
        session.id,
        members.len()
    );
    let text = format!(
        "Friendly reminder to set your availability for **{}** (deciding {}): {}",
        session.name,
        discord_timestamp(session.deadline, 'R'),
        jump_url(session)
    );
    for member in members {
        let user = serenity::UserId::new(member.id as u64);
        match user
            .direct_message(ctx, serenity::CreateMessage::new().content(&text))
            .await
        {
            Ok(_) => {}
            Err(e) if is_forbidden(&e) => {
                tracing::info!("Session {}: cannot DM {}", session.id, member.id)
            }
            Err(e) => tracing::warn!("Session {}: DM to {} failed: {e}", session.id, member.id),
        }
    }
    Ok(())
}

async fn send_last_call(
    ctx: &serenity::Context,
    data: &Data,
    session: &DraftSession,
) -> Result<(), Error> {
    let (members, _) = non_responders(ctx, data, session).await?;
    if members.is_empty() {
        return Ok(());
    }
    let mentions = members
        .iter()
        .map(|m| format!("<@{}>", m.id))
        .collect::<Vec<_>>()
        .join(" ");
    channel(session)
        .send_message(
            ctx,
            serenity::CreateMessage::new()
                .content(format!(
                    "Last call for **{}** availability — deciding {}. Still waiting on: {mentions}",
                    session.name,
                    discord_timestamp(session.deadline, 'R')
                ))
                .allowed_mentions(user_mentions()),
        )
        .await?;
    Ok(())
}

/// Is the locked-in slot within the day-of reminder window?
fn day_of_due(session: &DraftSession, now: NaiveDateTime) -> bool {
    if session.day_of_reminder_sent {
        return false;
    }
    let Some(picked) = session.picked_slot else {
        return false;
    };
    let until = picked - now;
    until > Duration::zero() && until <= Duration::hours(DAY_OF_REMINDER_HOURS_BEFORE)
}

async fn maybe_day_of_reminder(
    ctx: &serenity::Context,
    data: &Data,
    session: &DraftSession,
    now: NaiveDateTime,
) -> Result<(), Error> {
    if !day_of_due(session, now) {
        return Ok(());
    }
    let Some(picked) = session.picked_slot else {
        return Ok(());
    };
    let responses = db::get_responses(&data.pool, session.id).await?;
    let local = utc_to_local(picked);
    let day_iso = local.date_naive().format("%Y-%m-%d").to_string();
    let attendees = logic::attendees(&responses, &day_iso, chrono::Timelike::hour(&local) as i32);
    if !attendees.is_empty() {
        let mentions = attendees
            .iter()
            .map(|u| format!("<@{u}>"))
            .collect::<Vec<_>>()
            .join(" ");
        channel(session)
            .send_message(
                ctx,
                serenity::CreateMessage::new()
                    .content(format!(
                        "**{}** starts {}! {mentions}",
                        session.name,
                        discord_timestamp(picked, 'R')
                    ))
                    .allowed_mentions(user_mentions()),
            )
            .await?;
    }
    db::set_day_of_reminder_sent(&data.pool, session.id).await?;
    Ok(())
}

// ---------- announcement upkeep ----------

/// Best-effort refresh of the responded/out counts on the announcement embed.
pub(super) async fn update_announcement(
    ctx: &serenity::Context,
    data: &Data,
    session_id: i32,
) -> Result<(), Error> {
    let Some(session) = db::get_session(&data.pool, session_id).await? else {
        return Ok(());
    };
    let Some(message_id) = session.announcement_message_id else {
        return Ok(());
    };
    let responses = db::get_responses(&data.pool, session_id).await?;
    let (pending, _) = non_responders(ctx, data, &session).await?;
    let embed = embeds::announcement_embed(&session, &responses, Some(pending.len()));
    if let Err(e) = channel(&session)
        .edit_message(
            ctx,
            serenity::MessageId::new(message_id as u64),
            serenity::EditMessage::new().embed(embed),
        )
        .await
    {
        tracing::warn!("Session {session_id}: failed to update announcement: {e}");
    }
    Ok(())
}

async fn disable_announcement_buttons(ctx: &serenity::Context, session: &DraftSession) {
    let Some(message_id) = session.announcement_message_id else {
        return;
    };
    if let Err(e) = channel(session)
        .edit_message(
            ctx,
            serenity::MessageId::new(message_id as u64),
            serenity::EditMessage::new().components(vec![]),
        )
        .await
    {
        tracing::warn!(
            "Session {}: failed to disable announcement buttons: {e}",
            session.id
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dt(m: u32, d: u32, h: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, m, d)
            .unwrap()
            .and_hms_opt(h, 0, 0)
            .unwrap()
    }

    fn session(created: NaiveDateTime, deadline: NaiveDateTime, stage: i32) -> DraftSession {
        DraftSession {
            id: 1,
            guild_id: 10,
            channel_id: 20,
            announcement_message_id: Some(30),
            organizer_id: 40,
            role_id: 50,
            name: "Draft".into(),
            candidate_days: vec![NaiveDate::from_ymd_opt(2026, 7, 17).unwrap()],
            hour_start: 12,
            hour_end: 22,
            deadline,
            status: "collecting".into(),
            reminder_stage: stage,
            day_of_reminder_sent: false,
            picked_slot: None,
            created_at: created,
        }
    }

    #[test]
    fn clamps_deadline() {
        let days = [NaiveDate::from_ymd_opt(2026, 7, 17).unwrap()];
        // earliest slot 7/17 12:00 CDT = 17:00 UTC; latest sane = 14:00 UTC
        let now = dt(7, 10, 0);
        assert_eq!(clamp_deadline(now, 72, &days, 12), dt(7, 13, 0), "72h fits");
        assert_eq!(
            clamp_deadline(now, 336, &days, 12),
            dt(7, 17, 14),
            "clamped to 3h before"
        );
        let late = dt(7, 17, 13);
        assert_eq!(
            clamp_deadline(late, 72, &days, 12),
            dt(7, 17, 14),
            "max(latest_sane, now+1h)"
        );
        let later = dt(7, 17, 16);
        assert_eq!(
            clamp_deadline(later, 72, &days, 12),
            dt(7, 17, 17),
            "at least an hour from now"
        );
    }

    #[test]
    fn reminder_cadence() {
        let created = dt(7, 1, 0);
        let deadline = dt(7, 4, 0);
        assert_eq!(
            due_reminder(&session(created, deadline, 0), dt(7, 1, 23)),
            None
        );
        assert_eq!(
            due_reminder(&session(created, deadline, 0), dt(7, 2, 0)),
            Some(1)
        );
        assert_eq!(
            due_reminder(&session(created, deadline, 1), dt(7, 2, 5)),
            None
        );
        assert_eq!(
            due_reminder(&session(created, deadline, 1), dt(7, 3, 0)),
            Some(2)
        );
        assert_eq!(
            due_reminder(&session(created, deadline, 2), dt(7, 3, 11)),
            None
        );
        assert_eq!(
            due_reminder(&session(created, deadline, 2), dt(7, 3, 12)),
            Some(3)
        );
        // last call wins even if DM rounds were skipped
        assert_eq!(
            due_reminder(&session(created, deadline, 0), dt(7, 3, 12)),
            Some(3)
        );
        assert_eq!(
            due_reminder(&session(created, deadline, 3), dt(7, 3, 23)),
            None
        );
    }

    #[test]
    fn day_of_window() {
        let mut s = session(dt(7, 1, 0), dt(7, 4, 0), 3);
        assert!(!day_of_due(&s, dt(7, 5, 0)), "nothing picked");
        s.picked_slot = Some(dt(7, 5, 20));
        assert!(!day_of_due(&s, dt(7, 5, 17)));
        assert!(day_of_due(&s, dt(7, 5, 18)));
        assert!(day_of_due(&s, dt(7, 5, 19)));
        assert!(!day_of_due(&s, dt(7, 5, 20)), "already started");
        s.day_of_reminder_sent = true;
        assert!(!day_of_due(&s, dt(7, 5, 19)));
    }

    #[test]
    fn organizer_prompts() {
        let (lead, ask) = organizer_prompt(0, 6, Some(&("2026-07-17".into(), 20)));
        assert_eq!(lead, "All responses are in");
        assert_eq!(
            ask,
            "**Fri Jul 17 8 PM** works for all 6 responders. Confirm below to announce it and create the event, pick a different slot, or cancel the week."
        );
        let (lead, ask) = organizer_prompt(2, 3, None);
        assert_eq!(lead, "Deadline hit (2 never responded)");
        assert_eq!(
            ask,
            "No slot to propose: only **3** people are in (need 6). Pick a slot anyway, or cancel the week."
        );
        let (_, ask) = organizer_prompt(0, 7, None);
        assert!(ask.starts_with("No slot to propose: no single time works"));
    }

    #[test]
    fn slot_option_labels() {
        let mut grid = logic::Grid::new();
        grid.insert(("2026-07-17".into(), 20), [1, 2].into());
        grid.insert(("2026-07-17".into(), 19), [1].into());
        let opts = slot_options(&grid);
        assert_eq!(
            opts[0],
            (
                "Fri Jul 17 8 PM — 2 in".to_string(),
                "2026-07-17|20".to_string()
            )
        );
        assert_eq!(opts[1].1, "2026-07-17|19");
    }

    #[test]
    fn slash_command_shape_matches_python() {
        let cmd = draft().create_as_slash_command().expect("slash command");
        let json = serde_json::to_value(&cmd).unwrap();
        assert_eq!(json["name"], "draft");
        assert_eq!(json["description"], "Draft scheduling");
        assert_eq!(json["contexts"], serde_json::json!([0]), "guild only");
        let subs: Vec<&str> = json["options"]
            .as_array()
            .unwrap()
            .iter()
            .map(|o| o["name"].as_str().unwrap())
            .collect();
        assert_eq!(subs, ["schedule", "status", "pick", "cancel"]);

        let schedule = &json["options"][0];
        assert_eq!(schedule["description"], "Kick off scheduling for a draft");
        let opts = schedule["options"].as_array().unwrap();
        let names: Vec<&str> = opts.iter().map(|o| o["name"].as_str().unwrap()).collect();
        assert_eq!(
            names,
            [
                "name",
                "role",
                "dates",
                "deadline_hours",
                "hour_start",
                "hour_end"
            ]
        );
        assert_eq!(opts[0]["min_length"], 1);
        assert_eq!(opts[0]["max_length"], 60);
        assert_eq!(opts[0]["required"], true);
        assert_eq!(opts[3]["min_value"].as_f64(), Some(1.0));
        assert_eq!(opts[3]["max_value"].as_f64(), Some(336.0));
        assert_eq!(opts[3]["required"], false);
        assert_eq!(opts[5]["max_value"].as_f64(), Some(23.0));

        let pick = &json["options"][2];
        let names: Vec<&str> = pick["options"]
            .as_array()
            .unwrap()
            .iter()
            .map(|o| o["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["day", "hour", "draft"]);
        assert_eq!(pick["options"][2]["autocomplete"], true);
        assert_eq!(
            json["options"][1]["description"],
            "Show everyone's current responses for a draft"
        );
    }

    #[test]
    fn jump_urls() {
        let s = session(dt(7, 1, 0), dt(7, 4, 0), 0);
        assert_eq!(jump_url(&s), "https://discord.com/channels/10/20/30");
    }
}
