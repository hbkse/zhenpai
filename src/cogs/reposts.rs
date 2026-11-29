//! Leaves a raised eyebrow react on messages that are recent reposts.
//!
//! Port of cogs/reposts. Links to YouTube videos, Reddit posts and tweets are
//! remembered per channel for 3 days, in memory only.

// poise's generated parser calls `.into()` on String's `Infallible` parse
// error, which rustc >= 1.100 reports as an unreachable call.
#![allow(unreachable_code)]

use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use indexmap::IndexMap;
use poise::serenity_prelude as serenity;
use regex::Regex;

use crate::bot::{Command, Context, Data, Error};

const TTL: Duration = Duration::from_secs(3 * 24 * 60 * 60);
const CAPACITY: usize = 1000;

/// Checked in this order, like the Python list.
static PATTERNS: LazyLock<[Regex; 4]> = LazyLock::new(|| {
    [
        r"(https?://(?:www\.)?(?:youtube\.com/watch\?v=|youtu\.be/)[\w-]+)",
        r"(https?://(?:www\.)?reddit\.com/r/[\w-]+/comments/[\w-]+/[\w-]+)",
        r"(https?://(?:www\.)?twitter\.com/[\w-]+/status/[\w-]+)",
        r"(https?://(?:www\.)?x\.com/[\w-]+/status/[\w-]+)",
    ]
    .map(|p| Regex::new(p).unwrap())
});

static CACHE: LazyLock<Mutex<TtlCache>> =
    LazyLock::new(|| Mutex::new(TtlCache::new(CAPACITY, TTL)));

/// helpers/TTLCache.py, minus its bug: there, re-adding a key queued a second
/// expiry, and once the first expiry removed the key the second one raised
/// KeyError on every later access. Here a key simply expires `ttl` after it was
/// first added (as in Python before that crash); re-adding doesn't extend it.
struct TtlCache {
    entries: IndexMap<String, Instant>,
    capacity: usize,
    ttl: Duration,
}

impl TtlCache {
    fn new(capacity: usize, ttl: Duration) -> Self {
        Self {
            entries: IndexMap::new(),
            capacity,
            ttl,
        }
    }

    fn clear_expired(&mut self, now: Instant) {
        let ttl = self.ttl;
        self.entries
            .retain(|_, added| now.duration_since(*added) < ttl);
    }

    fn contains(&mut self, key: &str, now: Instant) -> bool {
        self.clear_expired(now);
        self.entries.contains_key(key)
    }

    /// Returns false when the cache is full (the key is not stored).
    fn insert(&mut self, key: String, now: Instant) -> bool {
        self.clear_expired(now);
        if self.entries.len() >= self.capacity {
            return false;
        }
        self.entries.entry(key).or_insert(now);
        true
    }

    /// Python's `repr()` of the cache dict, e.g. `{'1:https://x.com/a/status/1': True}`.
    fn python_repr(&mut self, now: Instant) -> String {
        self.clear_expired(now);
        let items: Vec<String> = self
            .entries
            .keys()
            .map(|k| format!("'{k}': True"))
            .collect();
        format!("{{{}}}", items.join(", "))
    }
}

/// All links in `content`, pattern by pattern, like the flattened re.findall results.
fn find_links(content: &str) -> Vec<&str> {
    PATTERNS
        .iter()
        .flat_map(|re| re.find_iter(content).map(|m| m.as_str()))
        .collect()
}

/// Records the message's links and says whether any were already seen in this channel.
fn record_links(cache: &mut TtlCache, channel_id: u64, content: &str, now: Instant) -> bool {
    let mut seen_before = false;
    for link in find_links(content) {
        let key = format!("{channel_id}:{link}");
        if cache.contains(&key, now) {
            seen_before = true;
        }
        if !cache.insert(key.clone(), now) {
            tracing::info!("Failed to set cache key: {key}");
        }
    }
    seen_before
}

pub fn commands() -> Vec<Command> {
    vec![debug_cache()]
}

pub async fn start(_ctx: &serenity::Context, _data: &Data) {}

pub async fn on_event(
    ctx: &serenity::Context,
    event: &serenity::FullEvent,
    _data: &Data,
) -> Result<(), Error> {
    let serenity::FullEvent::Message {
        new_message: message,
    } = event
    else {
        return Ok(());
    };
    if message.author.bot || message.content.is_empty() {
        return Ok(());
    }
    let repost = record_links(
        &mut CACHE.lock().unwrap(),
        message.channel_id.get(),
        &message.content,
        Instant::now(),
    );
    if repost {
        message.react(ctx, '🤨').await?;
    }
    Ok(())
}

#[poise::command(prefix_command, hide_in_help, discard_spare_arguments)]
async fn debug_cache(ctx: Context<'_>) -> Result<(), Error> {
    let text = {
        let mut cache = CACHE.lock().unwrap();
        let repr = cache.python_repr(Instant::now());
        format!("size: {} Cache: {repr}", cache.entries.len())
    };
    ctx.say(text).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_supported_links_in_pattern_order() {
        let text = "x https://x.com/a/status/1 and https://youtu.be/abc_-1 \
                    https://www.reddit.com/r/rust/comments/xyz/some_post/ \
                    https://twitter.com/u/status/9 https://www.youtube.com/watch?v=dQw4w9WgXcQ&t=1";
        assert_eq!(
            find_links(text),
            [
                "https://youtu.be/abc_-1",
                "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
                "https://www.reddit.com/r/rust/comments/xyz/some_post",
                "https://twitter.com/u/status/9",
                "https://x.com/a/status/1",
            ]
        );
        assert!(find_links("https://example.com/watch?v=1 https://x.com/home").is_empty());
    }

    #[test]
    fn reacts_only_to_reposts_in_the_same_channel() {
        let mut cache = TtlCache::new(CAPACITY, TTL);
        let now = Instant::now();
        let link = "look https://x.com/a/status/1";
        assert!(!record_links(&mut cache, 1, link, now));
        assert!(record_links(&mut cache, 1, link, now));
        assert!(!record_links(&mut cache, 2, link, now), "different channel");
        assert!(!record_links(&mut cache, 1, "no links here", now));
    }

    #[test]
    fn entries_expire_ttl_after_first_post() {
        let mut cache = TtlCache::new(10, Duration::from_secs(100));
        let t0 = Instant::now();
        assert!(cache.insert("k".into(), t0));
        assert!(
            cache.insert("k".into(), t0 + Duration::from_secs(60)),
            "re-adding doesn't extend the TTL"
        );
        assert!(cache.contains("k", t0 + Duration::from_secs(99)));
        assert!(!cache.contains("k", t0 + Duration::from_secs(100)));
    }

    #[test]
    fn full_cache_rejects_new_keys() {
        let mut cache = TtlCache::new(2, TTL);
        let now = Instant::now();
        assert!(cache.insert("a".into(), now));
        assert!(cache.insert("b".into(), now));
        assert!(!cache.insert("c".into(), now));
        assert!(!cache.contains("c", now));
        // Python also returned False for re-setting an existing key when full.
        assert!(!cache.insert("a".into(), now));
    }

    #[test]
    fn debug_repr_matches_python_dict() {
        let mut cache = TtlCache::new(10, TTL);
        let now = Instant::now();
        assert_eq!(cache.python_repr(now), "{}");
        cache.insert("1:https://x.com/a/status/1".into(), now);
        cache.insert("2:https://youtu.be/b".into(), now);
        assert_eq!(
            cache.python_repr(now),
            "{'1:https://x.com/a/status/1': True, '2:https://youtu.be/b': True}"
        );
    }
}
