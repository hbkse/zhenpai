//! The private menu behind /scryfall: what it shows and how each click changes it.
//!
//! Nothing here talks to Discord, so the whole flow can be tested against a fake Scryfall.

use poise::serenity_prelude as serenity;
use serenity::{ButtonStyle, CreateActionRow, CreateButton, CreateEmbed, CreateSelectMenu};

use super::api::{Api, Card, Problem};
use super::{card_embed, escape, truncate};

pub const PAGE_SIZE: usize = 10;

/// What the user asked for.
#[derive(Debug, Clone, Default)]
pub struct Request {
    pub query: String,
    pub set: Option<String>,
    pub choose_print: bool,
}

/// The results of one search, fetched from Scryfall as the user pages through them.
#[derive(Debug)]
pub struct Listing {
    query: String,
    prints: bool,
    total: usize,
    cards: Vec<Card>,
    api_pages: usize,
    has_more: bool,
}

impl Listing {
    async fn search(api: &Api, query: String, prints: bool) -> Result<Option<Self>, Problem> {
        Ok(api
            .search(&query, prints, 1)
            .await?
            .filter(|page| !page.data.is_empty())
            .map(|page| Self {
                query,
                prints,
                total: page.total_cards,
                cards: page.data,
                api_pages: 1,
                has_more: page.has_more,
            }))
    }

    fn pages(&self) -> usize {
        self.total.div_ceil(PAGE_SIZE)
    }

    fn page(&self, page: usize) -> &[Card] {
        let start = (page * PAGE_SIZE).min(self.cards.len());
        let end = (start + PAGE_SIZE).min(self.cards.len());
        &self.cards[start..end]
    }

    /// Fetch as much as it takes to show `page`.
    async fn load(&mut self, api: &Api, page: usize) -> Result<(), Problem> {
        while self.has_more && self.cards.len() < (page + 1) * PAGE_SIZE {
            let next = api
                .search(&self.query, self.prints, self.api_pages + 1)
                .await?;
            self.api_pages += 1;
            self.has_more = next.as_ref().is_some_and(|n| n.has_more);
            self.cards.extend(next.into_iter().flat_map(|n| n.data));
        }
        Ok(())
    }
}

#[derive(Debug)]
enum View {
    /// Nothing matched, or the search failed.
    Empty {
        text: String,
        suggestion: Option<Box<Card>>,
    },
    Cards {
        request: Request,
        list: Listing,
        page: usize,
    },
    /// The prints of one card.
    Prints {
        card: Box<Card>,
        list: Listing,
        page: usize,
    },
    Preview {
        card: Box<Card>,
        side: usize,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// Pick the card or print with this id.
    Pick(String),
    Suggestion,
    Previous,
    Next,
    Back,
    ChangePrint,
    Flip,
    Refine {
        query: String,
        set: Option<String>,
    },
    Post,
    Cancel,
}

#[derive(Debug)]
pub enum Step {
    /// Show the menu again.
    Show,
    /// Post this side of this card to the channel.
    Post(Box<Card>, usize),
    Cancel,
}

pub enum Start {
    /// There was nothing to choose, so post the card right away.
    Post(Box<Card>),
    Menu(Session),
}

pub struct Session {
    request: Request,
    /// The current view is last. Back returns to the one before it.
    views: Vec<View>,
    /// A problem to show above the current view.
    notice: Option<String>,
}

enum Found {
    Card(Box<Card>),
    Many(Listing),
    Nothing(Option<Box<Card>>),
}

/// An exact card name always wins. Anything else is a Scryfall search.
async fn find(api: &Api, request: &Request) -> Result<Found, Problem> {
    let (query, set) = (request.query.as_str(), request.set.as_deref());
    if let Some(card) = api.exact(query, set).await? {
        return Ok(Found::Card(card.into()));
    }
    let search = match set {
        Some(set) => format!("({query}) set:{set}"),
        None => query.to_string(),
    };
    match Listing::search(api, search, false).await? {
        Some(mut list) if list.total == 1 => Ok(Found::Card(list.cards.remove(0).into())),
        Some(list) => Ok(Found::Many(list)),
        None => {
            // A guess is only useful for names, not for searches like `t:dragon mv=9`.
            let suggestion = if query.contains([':', '=', '<', '>']) {
                None
            } else {
                // The search itself worked, so a failed guess isn't worth reporting.
                api.fuzzy(query).await.ok().flatten().map(Box::new)
            };
            Ok(Found::Nothing(suggestion))
        }
    }
}

/// Turn what the user gave as a set (a code, or a name they typed out) into a set code.
async fn resolve_set(api: &Api, set: Option<String>) -> Result<Option<String>, Problem> {
    let Some(set) = set.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    api.sets()
        .await?
        .iter()
        .find(|s| s.code.eq_ignore_ascii_case(&set) || s.name.eq_ignore_ascii_case(&set))
        .map(|s| Some(s.code.clone()))
        .ok_or(Problem::UnknownSet(set))
}

/// Every print of a card, or `None` if there is only the one.
async fn prints(api: &Api, card: &Card, set: Option<&str>) -> Result<Option<View>, Problem> {
    let Some(oracle_id) = card.oracle_id() else {
        return Ok(None);
    };
    let mut query = format!("oracleid:{oracle_id}");
    if let Some(set) = set {
        query.push_str(&format!(" set:{set}"));
    }
    let list = Listing::search(api, query, true).await?;
    Ok(list.filter(|l| l.total > 1).map(|list| View::Prints {
        card: card.clone().into(),
        list,
        page: 0,
    }))
}

impl Session {
    pub async fn start(api: &Api, request: Request) -> Start {
        let mut session = Self {
            request: request.clone(),
            views: Vec::new(),
            notice: None,
        };
        match session.open(api, request).await {
            Ok(View::Preview { card, .. }) => return Start::Post(card),
            Ok(view) => session.views.push(view),
            Err(problem) => session.views.push(View::Empty {
                text: problem.to_string(),
                suggestion: None,
            }),
        }
        Start::Menu(session)
    }

    /// Run a new search and return the view to show for it.
    async fn open(&mut self, api: &Api, mut request: Request) -> Result<View, Problem> {
        request.query = request.query.trim().to_string();
        // Kept even if the search fails, so Refine search starts from what was typed.
        self.request = request;
        let code = resolve_set(api, self.request.set.clone()).await?;
        self.request.set = code;
        let request = &self.request;
        Ok(match find(api, request).await? {
            Found::Card(card) => self.picked(api, card, request.set.as_deref()).await?,
            Found::Many(list) => View::Cards {
                request: request.clone(),
                list,
                page: 0,
            },
            Found::Nothing(suggestion) => View::Empty {
                text: format!("No cards match {}.", search_label(request)),
                suggestion,
            },
        })
    }

    async fn picked(&self, api: &Api, card: Box<Card>, set: Option<&str>) -> Result<View, Problem> {
        if self.request.choose_print
            && let Some(view) = prints(api, &card, set).await?
        {
            return Ok(view);
        }
        Ok(View::Preview { card, side: 0 })
    }

    pub async fn step(&mut self, api: &Api, action: Action) -> Step {
        self.notice = None;
        match self.try_step(api, action).await {
            Ok(step) => step,
            Err(problem) => {
                self.notice = Some(problem.to_string());
                Step::Show
            }
        }
    }

    async fn try_step(&mut self, api: &Api, action: Action) -> Result<Step, Problem> {
        let prints_below = self.prints_below();
        // The buttons on screen always fit the current view, except when a second click lands
        // before the menu updates. Those fall through to showing the menu again.
        let next = match (action, self.views.last_mut()) {
            (Action::Cancel, _) => return Ok(Step::Cancel),
            (Action::Post, Some(View::Preview { card, side })) => {
                return Ok(Step::Post(card.clone(), *side));
            }
            (Action::Flip, Some(View::Preview { card, side })) => {
                *side = (*side + 1) % card.sides();
                None
            }
            (
                Action::Next,
                Some(View::Cards { list, page, .. } | View::Prints { list, page, .. }),
            ) => {
                if *page + 1 < list.pages() {
                    list.load(api, *page + 1).await?;
                    *page += 1;
                }
                None
            }
            (Action::Previous, Some(View::Cards { page, .. } | View::Prints { page, .. })) => {
                *page = page.saturating_sub(1);
                None
            }
            (Action::Back, _) => {
                if self.views.len() > 1 {
                    self.views.pop();
                }
                None
            }
            (Action::Pick(id), Some(View::Cards { request, list, .. })) => {
                let set = request.set.clone();
                match list.cards.iter().find(|c| c.id == id).cloned() {
                    Some(card) => Some(self.picked(api, card.into(), set.as_deref()).await?),
                    None => None,
                }
            }
            (Action::Pick(id), Some(View::Prints { list, .. })) => list
                .cards
                .iter()
                .find(|c| c.id == id)
                .map(|card| View::Preview {
                    card: card.clone().into(),
                    side: 0,
                }),
            // Offered because the set had no match, so look at every set.
            (
                Action::Suggestion,
                Some(View::Empty {
                    suggestion: Some(card),
                    ..
                }),
            ) => {
                let card = card.clone();
                Some(self.picked(api, card, None).await?)
            }
            (Action::ChangePrint, Some(View::Preview { .. })) if prints_below => {
                self.views.pop();
                None
            }
            (Action::ChangePrint, Some(View::Preview { card, .. })) => {
                let view = prints(api, card, None).await?;
                if view.is_none() {
                    self.notice = Some("That card only has this one print.".into());
                }
                view
            }
            (Action::Refine { query, set }, _) => {
                let request = Request {
                    query,
                    set,
                    choose_print: self.request.choose_print,
                };
                Some(self.open(api, request).await?)
            }
            _ => None,
        };
        self.views.extend(next);
        Ok(Step::Show)
    }

    /// Is the current preview a pick from the list of prints right below it?
    fn prints_below(&self) -> bool {
        matches!(
            self.views.as_slice(),
            [.., View::Prints { card: listed, .. }, View::Preview { card, .. }]
                if listed.oracle_id() == card.oracle_id()
        )
    }

    pub fn request(&self) -> &Request {
        &self.request
    }

    pub fn notice(&self) -> &str {
        self.notice.as_deref().unwrap_or_default()
    }

    /// The current view as a message. `id` makes a component's custom id from an action's name.
    pub fn render(&self, id: impl Fn(&str) -> String) -> (CreateEmbed, Vec<CreateActionRow>) {
        let button =
            |action: &str, label: &str| CreateButton::new(id(action)).label(truncate(label, 80));
        let grey = |action, label| button(action, label).style(ButtonStyle::Secondary);

        let mut rows = Vec::new();
        let mut buttons = Vec::new();
        let embed = match self.views.last() {
            None => CreateEmbed::new(),
            Some(View::Empty { text, suggestion }) => {
                if let Some(card) = suggestion {
                    buttons.push(button("suggestion", &format!("Use {}", card.name)));
                }
                CreateEmbed::new().description(truncate(text, 2000))
            }
            Some(View::Cards {
                request,
                list,
                page,
            }) => {
                rows.push(menu(
                    id("pick"),
                    "Pick a card",
                    list.page(*page),
                    card_label,
                ));
                buttons.extend(page_buttons(&grey, list, *page));
                list_embed(list, *page, "cards", card_line).title(truncate(
                    &format!("Cards matching {}", search_label(request)),
                    256,
                ))
            }
            Some(View::Prints { card, list, page }) => {
                rows.push(menu(
                    id("pick"),
                    "Pick a print",
                    list.page(*page),
                    print_label,
                ));
                buttons.extend(page_buttons(&grey, list, *page));
                list_embed(list, *page, "prints", print_line)
                    .title(truncate(&format!("Prints of {}", escape(&card.name)), 256))
            }
            Some(View::Preview { card, side }) => {
                buttons.push(button("post", "Post").style(ButtonStyle::Success));
                buttons.push(grey("print", "Change print"));
                if card.sides() > 1 {
                    rows.push(CreateActionRow::Buttons(vec![grey("flip", "Flip card")]));
                }
                card_embed(card, *side)
            }
        };
        // From a pick in the list of prints, Change print already goes back to that list.
        if self.views.len() > 1 && !self.prints_below() {
            buttons.push(grey("back", "Back"));
        }
        buttons.push(grey("refine", "Refine search"));
        buttons.push(button("cancel", "Cancel").style(ButtonStyle::Danger));
        rows.push(CreateActionRow::Buttons(buttons));
        (embed, rows)
    }
}

fn page_buttons(
    grey: &impl Fn(&'static str, &'static str) -> CreateButton,
    list: &Listing,
    page: usize,
) -> Vec<CreateButton> {
    if list.pages() < 2 {
        return Vec::new();
    }
    vec![
        grey("previous", "Previous").disabled(page == 0),
        grey("next", "Next").disabled(page + 1 >= list.pages()),
    ]
}

fn menu(
    id: String,
    placeholder: &str,
    cards: &[Card],
    label: fn(&Card) -> (String, String),
) -> CreateActionRow {
    let options = cards
        .iter()
        .map(|card| {
            let (label, description) = label(card);
            let option = serenity::CreateSelectMenuOption::new(truncate(&label, 100), &card.id);
            if description.is_empty() {
                option
            } else {
                option.description(truncate(&description, 100))
            }
        })
        .collect();
    CreateActionRow::SelectMenu(
        CreateSelectMenu::new(id, serenity::CreateSelectMenuKind::String { options })
            .placeholder(placeholder),
    )
}

fn list_embed(list: &Listing, page: usize, noun: &str, line: fn(&Card) -> String) -> CreateEmbed {
    let first = page * PAGE_SIZE;
    let cards = list.page(page);
    let lines: Vec<String> = cards
        .iter()
        .enumerate()
        .map(|(i, card)| format!("{}. {}", first + i + 1, line(card)))
        .collect();
    CreateEmbed::new()
        .description(truncate(&lines.join("\n"), 4096))
        .footer(serenity::CreateEmbedFooter::new(format!(
            "{}-{} of {} {noun}",
            first + 1,
            first + cards.len(),
            list.total
        )))
}

/// The search as shown to the user, like `t:dragon` in M10.
fn search_label(request: &Request) -> String {
    let query = truncate(&request.query.replace('`', "'"), 150);
    match &request.set {
        Some(set) => format!("`{query}` in {}", set.to_uppercase()),
        None => format!("`{query}`"),
    }
}

/// Scryfall puts the type and mana cost on the faces of some two-sided cards.
fn type_line(card: &Card) -> Option<&str> {
    let face = card.card_faces.first();
    card.type_line
        .as_deref()
        .or_else(|| face.and_then(|f| f.type_line.as_deref()))
        .filter(|t| !t.is_empty())
}

fn mana_cost(card: &Card) -> Option<&str> {
    let face = card.card_faces.first();
    card.mana_cost
        .as_deref()
        .or_else(|| face.and_then(|f| f.mana_cost.as_deref()))
        .filter(|m| !m.is_empty())
}

fn join(parts: impl IntoIterator<Item = Option<String>>) -> String {
    let parts: Vec<String> = parts.into_iter().flatten().collect();
    parts.join(" · ")
}

fn link(text: &str, card: &Card) -> String {
    format!("[{}]({})", escape(text), card.scryfall_uri)
}

fn card_line(card: &Card) -> String {
    join([
        Some(link(&truncate(&card.name, 80), card)),
        mana_cost(card).map(str::to_string),
        type_line(card).map(|t| truncate(t, 80)),
    ])
}

fn card_label(card: &Card) -> (String, String) {
    (
        card.name.clone(),
        join([type_line(card).map(str::to_string), Some(print_name(card))]),
    )
}

/// Which print this is, like "Magic 2010 (M10) #146".
pub fn print_name(card: &Card) -> String {
    format!(
        "{} ({}) #{}",
        card.set_name,
        card.set.to_uppercase(),
        card.collector_number
    )
}

/// What sets a print apart from others: its year, artist and any special treatment.
fn print_details(card: &Card) -> String {
    let mut parts = vec![
        card.released_at
            .as_deref()
            .and_then(|d| d.split('-').next())
            .map(str::to_string),
        card.side(0).1.map(str::to_string),
    ];
    let mut tag = |show: bool, text: &str| parts.push(show.then(|| text.to_string()));
    tag(card.border_color == "borderless", "borderless");
    for (effect, text) in [
        ("showcase", "showcase"),
        ("extendedart", "extended art"),
        ("etched", "etched"),
        ("inverted", "inverted"),
    ] {
        tag(card.frame_effects.iter().any(|e| e == effect), text);
    }
    tag(card.full_art, "full art");
    tag(card.promo, "promo");
    tag(!matches!(card.lang.as_str(), "" | "en"), &card.lang);
    join(parts)
}

fn print_line(card: &Card) -> String {
    let details = print_details(card);
    join([
        Some(link(&print_name(card), card)),
        Some(escape(&details)).filter(|d| !d.is_empty()),
    ])
}

fn print_label(card: &Card) -> (String, String) {
    (print_name(card), print_details(card))
}

#[cfg(test)]
mod tests;
