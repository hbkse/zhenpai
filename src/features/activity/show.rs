//! `/stats member`, `/stats server` and `/stats private`, and the buttons under them.
//!
//! Anyone can look up anyone, so what gets posted only counts channels that every
//! member can see. Private channels are left out of the totals too, because even a
//! count would give something away. Visibility is checked each time stats are shown.
//!
//! Each button's id says what it shows, so buttons keep working after a restart.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;
use chrono::{DateTime, NaiveDate, Utc};
use poise::serenity_prelude as serenity;
use serenity::futures::future::join_all;
use serenity::{
    ChannelType, ComponentInteraction, CreateActionRow, CreateAllowedMentions, CreateAttachment,
    CreateButton, CreateInteractionResponse, CreateInteractionResponseMessage, EditAttachments,
    EditInteractionResponse, Guild, GuildChannel, GuildId, Member, Permissions, UserId,
};

use super::cards::{self, Bar, Card, Color, Face, Header};
use super::db::{self, read};
use super::summary::{self, Kind, Period};
use crate::bot::{Context, Data, Error};
use crate::util::{escape, http_status};

const BUTTON_PREFIX: &str = "stats:";
const PICTURE_TIMEOUT: Duration = Duration::from_secs(2);
/// Rows on a leaderboard.
const MEMBERS_SHOWN: usize = 10;
/// Members looked up at most to fill it, since many may have left the server.
const MEMBERS_CHECKED: usize = 100;
/// Channels with their own bar. The others share one.
const CHANNELS_SHOWN: usize = 6;

/// See when and where someone is active in this server
#[poise::command(slash_command, guild_only)]
pub async fn member(
    ctx: Context<'_>,
    #[description = "Who to look up. You, if left out"] who: Option<Member>,
    #[description = "Last 12 months, if left out"] period: Option<Period>,
) -> Result<(), Error> {
    let who = who.map_or(ctx.author().id, |member| member.user.id);
    answer(ctx, Subject::Member(who), period).await
}

/// See when and where this server is active, and who is most active
#[poise::command(slash_command, guild_only)]
pub async fn server(
    ctx: Context<'_>,
    #[description = "Last 12 months, if left out"] period: Option<Period>,
) -> Result<(), Error> {
    answer(ctx, Subject::Server, period).await
}

/// See your own activity with private channels included. Only you see the answer
#[poise::command(slash_command, guild_only, ephemeral)]
pub async fn private(
    ctx: Context<'_>,
    #[description = "Last 12 months, if left out"] period: Option<Period>,
) -> Result<(), Error> {
    answer(ctx, Subject::Private, period).await
}

async fn answer(ctx: Context<'_>, subject: Subject, period: Option<Period>) -> Result<(), Error> {
    // Also decides who sees the answer. The command's `ephemeral` doesn't apply to it.
    let only_for_them = subject == Subject::Private;
    if only_for_them {
        ctx.defer_ephemeral().await?;
    } else {
        ctx.defer().await?;
    }
    let view = View {
        owner: ctx.author().id,
        subject,
        period: period.unwrap_or(Period::Year),
        tab: Tab::Year,
        kind: Kind::Chat,
    };
    let asker = ctx.author_member().await.ok_or("no member in a server")?;
    let drawn = draw(ctx.serenity_context(), ctx.data(), &asker, view).await?;
    let mut reply = poise::CreateReply::default()
        .ephemeral(only_for_them)
        .components(view.buttons())
        .allowed_mentions(CreateAllowedMentions::new());
    reply = match drawn {
        Drawn::Picture(file) => reply.attachment(file),
        Drawn::Text(text) => reply.content(text),
    };
    ctx.send(reply).await?;
    Ok(())
}

pub async fn on_event(
    ctx: &serenity::Context,
    event: &serenity::FullEvent,
    data: &Data,
) -> Result<(), Error> {
    if let serenity::FullEvent::InteractionCreate {
        interaction: serenity::Interaction::Component(press),
    } = event
        && let Some(view) = View::from_id(&press.data.custom_id)
        && let Some(asker) = &press.member
    {
        on_press(ctx, data, press, asker, view).await?;
    }
    Ok(())
}

async fn on_press(
    ctx: &serenity::Context,
    data: &Data,
    press: &ComponentInteraction,
    asker: &Member,
    view: View,
) -> Result<(), Error> {
    if press.user.id != view.owner {
        let text = "Only the person who ran the command can use its buttons. \
                    `/stats member` gives you your own.";
        let message = CreateInteractionResponseMessage::new()
            .content(text)
            .ephemeral(true);
        press
            .create_response(ctx, CreateInteractionResponse::Message(message))
            .await?;
        return Ok(());
    }
    press
        .create_response(ctx, CreateInteractionResponse::Acknowledge)
        .await?;
    let (text, files) = match draw(ctx, data, asker, view).await? {
        Drawn::Picture(file) => (String::new(), EditAttachments::new().add(file)),
        Drawn::Text(text) => (text, EditAttachments::new()),
    };
    let edit = EditInteractionResponse::new()
        .content(text)
        .attachments(files)
        .components(view.buttons())
        .allowed_mentions(CreateAllowedMentions::new());
    press.edit_response(ctx, edit).await?;
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Subject {
    Member(UserId),
    Server,
    /// The owner, with private channels included.
    Private,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Year,
    Hours,
    Channels,
    Together,
    Members,
}

/// What a message shows, or what a button would change it to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct View {
    /// Who ran the command. Only they can press the buttons.
    owner: UserId,
    subject: Subject,
    period: Period,
    tab: Tab,
    kind: Kind,
}

const PERIODS: [(Period, &str); 4] = [
    (Period::Week, "7d"),
    (Period::Month, "30d"),
    (Period::Year, "12m"),
    (Period::AllTime, "all"),
];
const TABS: [(Tab, &str); 5] = [
    (Tab::Year, "Year"),
    (Tab::Hours, "Hours"),
    (Tab::Channels, "Channels"),
    (Tab::Together, "Together"),
    (Tab::Members, "Members"),
];
const KINDS: [(Kind, &str); 2] = [(Kind::Chat, "Chat"), (Kind::Voice, "Voice")];

fn name_of<T: PartialEq>(all: &[(T, &'static str)], wanted: T) -> &'static str {
    let found = all.iter().find(|(value, _)| *value == wanted);
    found.map_or("", |(_, name)| name)
}

fn from_name<T: Copy>(all: &[(T, &str)], name: &str) -> Option<T> {
    all.iter()
        .find(|(_, n)| *n == name)
        .map(|(value, _)| *value)
}

impl View {
    /// `row` keeps ids apart: the selected tab and the selected kind both lead to the
    /// view that is already showing, and ids can't repeat within a message.
    fn id(&self, row: &str) -> String {
        let subject = match self.subject {
            Subject::Member(user) => user.to_string(),
            Subject::Server => "server".into(),
            Subject::Private => "private".into(),
        };
        format!(
            "{BUTTON_PREFIX}{row}:{}:{subject}:{}:{}:{}",
            self.owner,
            name_of(&PERIODS, self.period),
            name_of(&TABS, self.tab),
            name_of(&KINDS, self.kind),
        )
    }

    fn from_id(id: &str) -> Option<Self> {
        let parts: Vec<&str> = id.strip_prefix(BUTTON_PREFIX)?.split(':').collect();
        let [_row, owner, subject, period, tab, kind] = parts[..] else {
            return None;
        };
        let user = |id: &str| id.parse().ok().filter(|id| *id != 0).map(UserId::new);
        Some(View {
            owner: user(owner)?,
            subject: match subject {
                "server" => Subject::Server,
                "private" => Subject::Private,
                id => Subject::Member(user(id)?),
            },
            period: from_name(&PERIODS, period)?,
            tab: from_name(&TABS, tab)?,
            kind: from_name(&KINDS, kind)?,
        })
    }

    fn buttons(&self) -> Vec<CreateActionRow> {
        let button = |view: View, row: &str, name: &str| {
            let style = if view == *self {
                serenity::ButtonStyle::Primary
            } else {
                serenity::ButtonStyle::Secondary
            };
            CreateButton::new(view.id(row)).label(name).style(style)
        };
        let not_for_subject = match self.subject {
            Subject::Server => Tab::Together,
            Subject::Member(_) | Subject::Private => Tab::Members,
        };
        let tabs = TABS
            .into_iter()
            .filter(|(tab, _)| *tab != not_for_subject)
            .map(|(tab, name)| button(View { tab, ..*self }, "tab", name));
        let mut rows = vec![CreateActionRow::Buttons(tabs.collect())];
        if self.tab != Tab::Together {
            let kinds = KINDS
                .into_iter()
                .map(|(kind, name)| button(View { kind, ..*self }, "kind", name));
            rows.push(CreateActionRow::Buttons(kinds.collect()));
        }
        rows
    }
}

/// What this needs to know about a server, copied out of the cache.
struct Server {
    id: GuildId,
    name: String,
    icon: Option<String>,
    channels: HashMap<i64, Channel>,
}

struct Channel {
    name: String,
    /// Every member can see it.
    public: bool,
    /// The person asking can see it.
    visible: bool,
}

impl Server {
    fn new(guild: &Guild, asker: &Member) -> Self {
        let channels = guild.channels.values().map(|channel| {
            let prefix = match channel.kind {
                ChannelType::Voice | ChannelType::Stage => "",
                _ => "#",
            };
            let described = Channel {
                name: format!("{prefix}{}", channel.name),
                public: everyone_can_see(guild, channel),
                visible: guild
                    .user_permissions_in(channel, asker)
                    .contains(Permissions::VIEW_CHANNEL),
            };
            (channel.id.get() as i64, described)
        });
        Server {
            id: guild.id,
            name: guild.name.clone(),
            icon: guild.icon.map(|hash| {
                let id = guild.id;
                format!("https://cdn.discordapp.com/icons/{id}/{hash}.webp?size=128")
            }),
            channels: channels.collect(),
        }
    }

    /// Deleted channels aren't known, so they count as private.
    fn public_channels(&self) -> Vec<i64> {
        let public = self.channels.iter().filter(|(_, c)| c.public);
        public.map(|(id, _)| *id).collect()
    }
}

/// Whether someone with no roles can see a channel.
fn everyone_can_see(guild: &Guild, channel: &GuildChannel) -> bool {
    // The @everyone role has the server's own id.
    let role = serenity::RoleId::new(guild.id.get());
    let Some(everyone) = guild.roles.get(&role) else {
        return false;
    };
    if everyone.permissions.contains(Permissions::ADMINISTRATOR) {
        return true;
    }
    let mut allowed = everyone.permissions;
    for overwrite in &channel.permission_overwrites {
        if overwrite.kind == serenity::PermissionOverwriteType::Role(role) {
            allowed = (allowed & !overwrite.deny) | overwrite.allow;
        }
    }
    allowed.contains(Permissions::VIEW_CHANNEL)
}

enum Drawn {
    Picture(CreateAttachment),
    Text(String),
}

async fn draw(
    ctx: &serenity::Context,
    data: &Data,
    asker: &Member,
    view: View,
) -> Result<Drawn, Error> {
    // The command isn't offered in other servers, but Discord can take a while to notice.
    if !super::is_enabled(asker.guild_id) {
        return Ok(Drawn::Text("Stats are off in this server.".into()));
    }
    let server = {
        let guild = ctx.cache.guild(asker.guild_id);
        let guild = guild.as_deref().ok_or("the server is not in the cache")?;
        Server::new(guild, asker)
    };
    let members = Members {
        ctx,
        data,
        server: &server,
    };
    let subject = match view.subject {
        Subject::Server => None,
        Subject::Private => Some(asker.clone()),
        Subject::Member(id) if id == asker.user.id => Some(asker.clone()),
        Subject::Member(id) => match members.find(id).await {
            Some(member) => Some(member),
            None => return Ok(Drawn::Text("They aren't in this server anymore.".into())),
        },
    };
    let face = match &subject {
        Some(member) if member.user.bot => {
            return Ok(Drawn::Text("Bots aren't tracked.".into()));
        }
        Some(member) => members.face(member).await,
        None => Face {
            name: server.name.clone(),
            picture: match &server.icon {
                Some(url) => members.picture(url).await,
                None => None,
            },
        },
    };

    let request = Request {
        view,
        user: subject.map(|member| member.user.id),
        face,
        now: Utc::now(),
    };
    match request.card(&members).await? {
        Ok(card) => {
            let alt = card.alt.clone();
            let png = tokio::task::spawn_blocking(move || card.to_png())
                .await
                .context("drawing panicked")??;
            // Discord allows 1024 characters.
            let alt = crate::util::truncate(&alt, 1000);
            let file = CreateAttachment::bytes(png, "stats.png").description(alt);
            Ok(Drawn::Picture(file))
        }
        Err(text) => Ok(Drawn::Text(text)),
    }
}

/// Looks up members and their pictures.
struct Members<'a> {
    ctx: &'a serenity::Context,
    data: &'a Data,
    server: &'a Server,
}

impl Members<'_> {
    /// `None` if they left the server or Discord didn't answer.
    async fn find(&self, id: UserId) -> Option<Member> {
        match self.server.id.member(self.ctx, id).await {
            Ok(member) => Some(member),
            Err(e) => {
                if http_status(&e) != Some(404) {
                    tracing::warn!("stats: can't look up member {id}: {e}");
                }
                None
            }
        }
    }

    async fn face(&self, member: &Member) -> Face {
        let url = member.user.static_face().replace("size=1024", "size=128");
        Face {
            name: member.display_name().to_string(),
            picture: self.picture(&url).await,
        }
    }

    async fn picture(&self, url: &str) -> Option<Arc<Vec<u8>>> {
        let request = self.data.http.get(url).timeout(PICTURE_TIMEOUT);
        let response = request.send().await.ok()?.error_for_status().ok()?;
        Some(Arc::new(response.bytes().await.ok()?.to_vec()))
    }

    /// The highest rows that belong to people still in the server, as bars and faces.
    /// Also says which row is `own`.
    async fn rank(
        &self,
        kind: Kind,
        rows: Vec<(i64, f64)>,
        own: UserId,
    ) -> (Vec<Bar>, Vec<Face>, Option<usize>) {
        let candidates = &rows[..rows.len().min(MEMBERS_CHECKED)];
        let mut shown: Vec<(Member, f64)> = Vec::new();
        for some in candidates.chunks(MEMBERS_SHOWN) {
            let found = join_all(some.iter().map(async |(id, value)| {
                let member = self.find(UserId::new(*id as u64)).await?;
                Some((member, *value))
            }));
            shown.extend(found.await.into_iter().flatten());
            if shown.len() >= MEMBERS_SHOWN {
                break;
            }
        }
        shown.truncate(MEMBERS_SHOWN);
        let faces = join_all(shown.iter().map(|(member, _)| self.face(member))).await;
        let bars = shown.iter().map(|(member, value)| Bar {
            name: member.display_name().to_string(),
            value: *value,
            label: summary::amount(kind, *value),
            is_rest: false,
        });
        let own = shown.iter().position(|(member, _)| member.user.id == own);
        (bars.collect(), faces, own)
    }
}

/// Everything known before reading any activity.
struct Request {
    view: View,
    /// `None` for the whole server.
    user: Option<UserId>,
    face: Face,
    now: DateTime<Utc>,
}

/// The days a card covers.
#[derive(Debug, PartialEq)]
struct Span {
    since: DateTime<Utc>,
    /// Like "last 12 months", or "since Dec 24, 2026" if tracking started within it.
    label: String,
}

impl Span {
    /// `tracked_from` is when the server's records begin, or `None` if they go back to
    /// the start of the server.
    fn new(period: Period, tracked_from: Option<DateTime<Utc>>, today: NaiveDate) -> Self {
        let start = period.first_day(today).map(summary::start_of);
        match (start, tracked_from) {
            (Some(start), Some(tracked)) if tracked <= start => Span {
                since: start,
                label: period.label().into(),
            },
            (_, Some(tracked)) => Span {
                since: tracked,
                label: format!(
                    "since {}",
                    summary::local_date(tracked).format("%b %-d, %Y")
                ),
            },
            (start, None) => Span {
                since: start.unwrap_or(DateTime::UNIX_EPOCH),
                label: period.label().into(),
            },
        }
    }
}

/// When a server's records of one kind begin, or `None` if they go back to its start.
/// Old chat that is still being read in is left out until all of it is there.
fn tracked_from(server: &db::Server, kind: Kind) -> Option<DateTime<Utc>> {
    match kind {
        Kind::Chat if server.chat_history_done_at.is_some() => None,
        Kind::Chat => Some(server.tracking_since),
        Kind::Voice => {
            let rebuilt = server.voice_history_done_at.and(server.voice_history_from);
            Some(rebuilt.map_or(server.tracking_since, |from| {
                from.min(server.tracking_since)
            }))
        }
    }
}

impl Request {
    /// The card, or a sentence to say instead when there is nothing to draw.
    async fn card(&self, members: &Members<'_>) -> Result<Result<Card, String>, Error> {
        let pool = &members.data.pool;
        let Some(tracked) = db::get_server(pool, members.server.id).await? else {
            return Ok(Err("Nothing has been recorded in this server yet.".into()));
        };
        let channels = match self.view.subject {
            Subject::Private => None,
            Subject::Member(_) | Subject::Server => Some(members.server.public_channels()),
        };
        if channels.as_ref().is_some_and(Vec::is_empty) {
            let text = "No channel here is visible to @everyone, so there is nothing that can \
                        be shown to everyone. `/stats private` shows you your own activity.";
            return Ok(Err(text.into()));
        }

        let View { period, tab, .. } = self.view;
        // Voice is the only kind that Together has.
        let kind = if tab == Tab::Together {
            Kind::Voice
        } else {
            self.view.kind
        };
        let color = match kind {
            Kind::Chat => Color::Blue,
            Kind::Voice => Color::Green,
        };
        let today = summary::local_date(self.now);
        let period = if tab == Tab::Year {
            Period::Year
        } else {
            period
        };
        let tracked = tracked_from(&tracked, kind);
        let span = Span::new(period, tracked, today);
        let filter = read::Filter {
            guild_id: members.server.id,
            user_id: self.user,
            channels,
            since: span.since,
        };
        let name = match self.view.subject {
            Subject::Private => format!("{} with private channels", self.face.name),
            Subject::Member(_) | Subject::Server => self.face.name.clone(),
        };
        let subtitle = |detail: &str| match detail {
            "" => format!("{name}, {}", span.label),
            _ => format!("{name}, {detail}, {}", span.label),
        };
        let header = |title: String, detail: &str| Header {
            face: self.face.clone(),
            title,
            subtitle: subtitle(detail),
        };

        let card = match tab {
            Tab::Year => {
                let hours = hours(pool, &filter, kind).await?;
                if hours.is_empty() {
                    return Ok(Err(self.nothing(pool, kind, &span).await?));
                }
                let days = summary::by_day(&hours);
                let first = cards::first_day_of_year(today);
                cards::year(
                    &header(summary::headline(kind, summary::total(&hours)), ""),
                    &summary::best_days(kind, &days),
                    color,
                    today,
                    tracked.map_or(first, summary::local_date),
                    |day| days.get(&day).copied().unwrap_or(0.0),
                )
            }
            Tab::Hours => {
                let hours = hours(pool, &filter, kind).await?;
                if hours.is_empty() {
                    return Ok(Err(self.nothing(pool, kind, &span).await?));
                }
                let grid = summary::by_weekday(&hours);
                let detail = match kind {
                    Kind::Chat => "chat, Central time",
                    Kind::Voice => "voice, Central time",
                };
                cards::hours(&header(summary::busiest_hour(&grid), detail), color, &grid)
            }
            Tab::Channels => {
                let (rows, first) = by_channel(pool, &filter, kind).await?;
                let Some(first) = first else {
                    return Ok(Err(self.nothing(pool, kind, &span).await?));
                };
                let total = rows.iter().map(|(_, value)| value).sum();
                let weekly = summary::weekly(kind, total, first, self.now).unwrap_or_default();
                let bars = channel_bars(&members.server.channels, kind, rows);
                let title = format!("Mostly in {}", bars[0].name);
                cards::bars(&header(title, &weekly), color, &bars)
            }
            Tab::Together => {
                let mine = read::stays(pool, &filter).await?;
                let where_i_was = mine.iter().map(|stay| stay.channel_id).collect();
                let everyone = read::Filter {
                    user_id: None,
                    channels: Some(where_i_was),
                    ..filter
                };
                let rows = summary::time_together(&mine, &read::stays(pool, &everyone).await?);
                let (bars, faces, _) = members.rank(kind, rows, self.view.owner).await;
                if bars.is_empty() {
                    return Ok(Err(self.nothing(pool, kind, &span).await?));
                }
                let title = format!("Mostly with {}", bars[0].name);
                let header = header(title, "in voice");
                cards::ranking(&header, color, &bars, &faces, None)
            }
            Tab::Members => {
                let rows = match kind {
                    Kind::Chat => {
                        let rows =
                            read::messages_by_member(pool, &filter, MEMBERS_CHECKED as i64).await?;
                        rows.into_iter().map(|(id, n)| (id, n as f64)).collect()
                    }
                    Kind::Voice => {
                        summary::voice_by(&read::stays(pool, &filter).await?, |s| s.user_id)
                    }
                };
                let (bars, faces, own) = members.rank(kind, rows, self.view.owner).await;
                if bars.is_empty() {
                    return Ok(Err(self.nothing(pool, kind, &span).await?));
                }
                let title = match kind {
                    Kind::Chat => "Most messages",
                    Kind::Voice => "Most time in voice",
                };
                cards::ranking(&header(title.into(), ""), color, &bars, &faces, own)
            }
        };
        Ok(Ok(card))
    }

    async fn nothing(&self, pool: &sqlx::PgPool, kind: Kind, span: &Span) -> Result<String, Error> {
        if self.user == Some(self.view.owner) && read::is_opted_out(pool, self.view.owner).await? {
            let text = "You opted out, so nothing about you is recorded. `/stats optin` turns \
                        it back on.";
            return Ok(text.into());
        }
        let what = match (self.view.tab, kind) {
            (Tab::Together, _) => "time in voice with someone else",
            (_, Kind::Chat) => "messages",
            (_, Kind::Voice) => "time in voice",
        };
        let name = escape(&self.face.name);
        Ok(format!("No {what} recorded for {name}, {}.", span.label))
    }
}

async fn hours(
    pool: &sqlx::PgPool,
    filter: &read::Filter,
    kind: Kind,
) -> sqlx::Result<summary::Hours> {
    Ok(match kind {
        Kind::Chat => {
            let rows = read::messages_by_hour(pool, filter).await?;
            rows.into_iter().map(|(hour, n)| (hour, n as f64)).collect()
        }
        Kind::Voice => summary::voice_hours(&read::stays(pool, filter).await?),
    })
}

/// Totals by channel, highest first, and when the earliest of it happened.
async fn by_channel(
    pool: &sqlx::PgPool,
    filter: &read::Filter,
    kind: Kind,
) -> sqlx::Result<(Vec<(i64, f64)>, Option<DateTime<Utc>>)> {
    Ok(match kind {
        Kind::Chat => {
            let rows = read::messages_by_channel(pool, filter).await?;
            let first = rows.iter().map(|(_, _, first)| *first).min();
            let rows = rows.into_iter().map(|(id, n, _)| (id, n as f64));
            (rows.collect(), first)
        }
        Kind::Voice => {
            let stays = read::stays(pool, filter).await?;
            let first = stays.iter().map(|stay| stay.started_at).min();
            (summary::voice_by(&stays, |s| s.channel_id), first)
        }
    })
}

/// Channels that are deleted, or that the person asking can no longer see, share one
/// bar without a name. Only `/stats private` ever has those.
fn channel_bars(channels: &HashMap<i64, Channel>, kind: Kind, rows: Vec<(i64, f64)>) -> Vec<Bar> {
    let mut named: Vec<(String, f64)> = Vec::new();
    let mut hidden = 0.0;
    for (id, value) in rows {
        match channels.get(&id).filter(|c| c.public || c.visible) {
            Some(channel) => named.push((channel.name.clone(), value)),
            None => hidden += value,
        }
    }
    let bar = |name: String, value: f64, is_rest: bool| Bar {
        name,
        value,
        label: summary::amount(kind, value),
        is_rest,
    };
    // A shared bar for a single channel would save no room.
    let rest = if named.len() > CHANNELS_SHOWN + 1 {
        named.split_off(CHANNELS_SHOWN)
    } else {
        Vec::new()
    };
    let mut bars: Vec<Bar> = named
        .into_iter()
        .map(|(name, value)| bar(name, value, false))
        .collect();
    if !rest.is_empty() {
        let total = rest.iter().map(|(_, value)| value).sum();
        bars.push(bar(format!("{} others", rest.len()), total, true));
    }
    if hidden > 0.0 {
        bars.push(bar("No longer visible".into(), hidden, true));
    }
    bars
}

#[cfg(test)]
mod tests;
