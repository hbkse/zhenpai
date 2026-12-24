//! A small client for the parts of the Scryfall API that /scryfall uses.
//!
//! Scryfall requires a User-Agent and an Accept header on every request, allows
//! 2 requests a second to /cards/search and /cards/named and 10 a second to
//! everything else, and blocks clients for 30 seconds after a 429.
//! See https://scryfall.com/docs/api and https://scryfall.com/docs/api/rate-limits.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use reqwest::StatusCode;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use tokio::time::Instant;

const BASE_URL: &str = "https://api.scryfall.com";
const USER_AGENT: &str = concat!("ZhenpaiDiscordBot/", env!("CARGO_PKG_VERSION"));
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const RATE_WINDOW: Duration = Duration::from_secs(1);
const LOCKOUT: Duration = Duration::from_secs(30);
const SET_LIST_MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);

/// Autocomplete answers are useless once the user has typed on, so don't queue for long.
const AUTOCOMPLETE_MAX_WAIT: Duration = Duration::from_millis(300);
const MAX_WAIT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Deserialize)]
pub struct Images {
    pub png: Option<String>,
    pub large: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Face {
    pub oracle_id: Option<String>,
    pub type_line: Option<String>,
    pub mana_cost: Option<String>,
    pub artist: Option<String>,
    pub image_uris: Option<Images>,
}

/// One print of a card.
#[derive(Debug, Clone, Deserialize)]
pub struct Card {
    pub id: String,
    pub oracle_id: Option<String>,
    pub name: String,
    pub scryfall_uri: String,
    pub released_at: Option<String>,
    pub type_line: Option<String>,
    pub mana_cost: Option<String>,
    pub set: String,
    pub set_name: String,
    pub collector_number: String,
    pub artist: Option<String>,
    pub image_uris: Option<Images>,
    #[serde(default)]
    pub card_faces: Vec<Face>,
    #[serde(default)]
    pub lang: String,
    #[serde(default)]
    pub border_color: String,
    #[serde(default)]
    pub frame_effects: Vec<String>,
    #[serde(default)]
    pub full_art: bool,
    #[serde(default)]
    pub promo: bool,
}

impl Card {
    /// The id shared by every print of this card. Reversible cards only have it on their faces.
    pub fn oracle_id(&self) -> Option<&str> {
        self.oracle_id
            .as_deref()
            .or_else(|| self.card_faces.iter().find_map(|f| f.oracle_id.as_deref()))
    }

    /// How many sides have their own picture. Split and adventure cards have one.
    pub fn sides(&self) -> usize {
        if self.image_uris.is_some() {
            return 1;
        }
        self.card_faces
            .iter()
            .filter(|f| f.image_uris.is_some())
            .count()
            .max(1)
    }

    /// The whole-card image and the artist for one side.
    pub fn side(&self, side: usize) -> (Option<&str>, Option<&str>) {
        let face = self
            .card_faces
            .iter()
            .filter(|f| f.image_uris.is_some())
            .nth(side);
        let images = self
            .image_uris
            .as_ref()
            .or_else(|| face.and_then(|f| f.image_uris.as_ref()));
        let image = images.and_then(|i| i.png.as_deref().or(i.large.as_deref()));
        let artist = face
            .and_then(|f| f.artist.as_deref())
            .or(self.artist.as_deref())
            .filter(|a| !a.is_empty());
        (image, artist)
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Set {
    pub code: String,
    pub name: String,
    #[serde(default)]
    pub set_type: String,
}

#[derive(Debug, Deserialize)]
pub struct SearchPage {
    pub total_cards: usize,
    pub has_more: bool,
    pub data: Vec<Card>,
}

#[derive(Debug, Deserialize)]
struct List<T> {
    data: Vec<T>,
}

/// Why a lookup failed. The `Display` text is shown to the user.
#[derive(Debug, Clone, PartialEq)]
pub enum Problem {
    /// Scryfall couldn't read the search. Holds its explanation.
    BadSearch(String),
    UnknownSet(String),
    Busy,
    Unavailable,
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BadSearch(why) => write!(f, "Scryfall couldn't read that search. {why}"),
            Self::UnknownSet(set) => write!(
                f,
                "I don't know a set called \"{set}\". Pick one from the suggestions, or use its code, like `m10`."
            ),
            Self::Busy => {
                f.write_str("Scryfall is getting too many requests. Try again in a minute.")
            }
            Self::Unavailable => f.write_str("I couldn't reach Scryfall. Try again in a minute."),
        }
    }
}

/// Allows `per_second` requests in any one-second window.
struct Limiter {
    per_second: usize,
    recent: Mutex<VecDeque<Instant>>,
}

impl Limiter {
    fn new(per_second: usize) -> Self {
        Self {
            per_second,
            recent: Mutex::new(VecDeque::new()),
        }
    }

    /// Reserve the next free slot, unless it is more than `max_wait` away.
    fn reserve(&self, now: Instant, max_wait: Duration) -> Option<Instant> {
        let mut recent = self.recent.lock().unwrap();
        let slot = if recent.len() < self.per_second {
            now
        } else {
            now.max(recent[0] + RATE_WINDOW)
        };
        if slot > now + max_wait {
            return None;
        }
        if recent.len() == self.per_second {
            recent.pop_front();
        }
        recent.push_back(slot);
        Some(slot)
    }
}

type CachedSets = Option<(Instant, Arc<Vec<Set>>)>;

pub struct Api {
    http: reqwest::Client,
    base: String,
    search_limit: Limiter,
    other_limit: Limiter,
    locked_until: Mutex<Option<Instant>>,
    sets: tokio::sync::Mutex<CachedSets>,
}

impl Api {
    pub fn new() -> Self {
        Self::build(BASE_URL, 2, 10)
    }

    pub fn build(base: &str, searches_per_second: usize, others_per_second: usize) -> Self {
        Self {
            http: reqwest::Client::builder()
                .user_agent(USER_AGENT)
                .timeout(REQUEST_TIMEOUT)
                .build()
                .expect("static client options are valid"),
            base: base.to_string(),
            search_limit: Limiter::new(searches_per_second),
            other_limit: Limiter::new(others_per_second),
            locked_until: Mutex::new(None),
            sets: tokio::sync::Mutex::new(None),
        }
    }

    /// The card with exactly this name (ignoring case and punctuation).
    pub async fn exact(&self, name: &str, set: Option<&str>) -> Result<Option<Card>, Problem> {
        let mut params = vec![("exact", name)];
        params.extend(set.map(|s| ("set", s)));
        self.named(&params).await
    }

    /// The one card whose name is close to `name`, if there is just one.
    pub async fn fuzzy(&self, name: &str) -> Result<Option<Card>, Problem> {
        self.named(&[("fuzzy", name)]).await
    }

    async fn named(&self, params: &[(&str, &str)]) -> Result<Option<Card>, Problem> {
        match self
            .get(&self.search_limit, MAX_WAIT, "/cards/named", params)
            .await
        {
            // It refuses names with no letters in them; those just aren't card names.
            Err(Problem::BadSearch(_)) => Ok(None),
            other => other,
        }
    }

    /// One page (up to 175 cards) of a search. `None` means nothing matched.
    pub async fn search(
        &self,
        query: &str,
        prints: bool,
        page: usize,
    ) -> Result<Option<SearchPage>, Problem> {
        let page = page.to_string();
        let mut params = vec![("q", query), ("page", &page)];
        if prints {
            // The same settings as the `prints_search_uri` on a card.
            params.extend([
                ("unique", "prints"),
                ("order", "released"),
                ("include_extras", "true"),
                ("include_variations", "true"),
            ]);
        }
        self.get(&self.search_limit, MAX_WAIT, "/cards/search", &params)
            .await
    }

    pub async fn card(&self, id: &str) -> Result<Option<Card>, Problem> {
        self.get(&self.other_limit, MAX_WAIT, &format!("/cards/{id}"), &[])
            .await
    }

    /// Up to 20 card names for what the user has typed so far.
    pub async fn autocomplete(&self, partial: &str) -> Result<Vec<String>, Problem> {
        let names: Option<List<String>> = self
            .get(
                &self.other_limit,
                AUTOCOMPLETE_MAX_WAIT,
                "/cards/autocomplete",
                &[("q", partial)],
            )
            .await?;
        Ok(names.map(|l| l.data).unwrap_or_default())
    }

    /// Every set, newest first. Fetched at most once a day.
    pub async fn sets(&self) -> Result<Arc<Vec<Set>>, Problem> {
        let mut cached = self.sets.lock().await;
        if let Some((fetched, sets)) = &*cached
            && fetched.elapsed() < SET_LIST_MAX_AGE
        {
            return Ok(sets.clone());
        }
        let list: Option<List<Set>> = self.get(&self.other_limit, MAX_WAIT, "/sets", &[]).await?;
        let sets = Arc::new(list.ok_or(Problem::Unavailable)?.data);
        *cached = Some((Instant::now(), sets.clone()));
        Ok(sets)
    }

    async fn get<T: DeserializeOwned>(
        &self,
        limit: &Limiter,
        max_wait: Duration,
        path: &str,
        params: &[(&str, &str)],
    ) -> Result<Option<T>, Problem> {
        let slot = limit
            .reserve(Instant::now(), max_wait)
            .ok_or(Problem::Busy)?;
        tokio::time::sleep_until(slot).await;
        if self
            .locked_until
            .lock()
            .unwrap()
            .is_some_and(|t| Instant::now() < t)
        {
            return Err(Problem::Busy);
        }

        let unavailable = |e: &dyn std::fmt::Display| {
            tracing::warn!("Scryfall request to {path} failed: {e}");
            Problem::Unavailable
        };
        let mut url =
            reqwest::Url::parse(&format!("{}{path}", self.base)).map_err(|e| unavailable(&e))?;
        if !params.is_empty() {
            url.query_pairs_mut().extend_pairs(params);
        }
        let resp = self
            .http
            .get(url)
            .header("Accept", "application/json")
            .send()
            .await
            .map_err(|e| unavailable(&e.without_url()))?;

        match resp.status() {
            StatusCode::OK => resp
                .json()
                .await
                .map(Some)
                .map_err(|e| unavailable(&e.without_url())),
            StatusCode::NOT_FOUND => Ok(None),
            StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY => {
                #[derive(Deserialize)]
                struct Details {
                    #[serde(default)]
                    details: String,
                }
                let details = resp.json().await.map(|d: Details| d.details);
                Err(Problem::BadSearch(details.unwrap_or_default()))
            }
            StatusCode::TOO_MANY_REQUESTS => {
                tracing::warn!("Scryfall rate limited us on {path}");
                *self.locked_until.lock().unwrap() = Some(Instant::now() + LOCKOUT);
                Err(Problem::Busy)
            }
            status => Err(unavailable(&status)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limiter_spreads_requests_over_the_window() {
        let limiter = Limiter::new(2);
        let now = Instant::now();
        let ms = Duration::from_millis;
        assert_eq!(limiter.reserve(now, MAX_WAIT), Some(now));
        assert_eq!(
            limiter.reserve(now + ms(400), MAX_WAIT),
            Some(now + ms(400))
        );
        // The third waits until the first is a second old, the fourth for the second.
        assert_eq!(
            limiter.reserve(now + ms(500), MAX_WAIT),
            Some(now + ms(1000))
        );
        assert_eq!(
            limiter.reserve(now + ms(500), MAX_WAIT),
            Some(now + ms(1400))
        );
        // Giving up doesn't use a slot.
        assert_eq!(limiter.reserve(now + ms(500), ms(300)), None);
        assert_eq!(
            limiter.reserve(now + ms(500), MAX_WAIT),
            Some(now + ms(2000))
        );
        assert_eq!(
            limiter.reserve(now + ms(9000), MAX_WAIT),
            Some(now + ms(9000))
        );
    }
}
