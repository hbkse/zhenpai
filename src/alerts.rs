//! DMs the owner when something goes wrong while the bot is running.
//!
//! Everything logged at ERROR level, plus every panic, becomes an alert, so to
//! make a failure alert the owner, log it with `tracing::error!`. Failures the
//! owner can't act on belong at WARN.
//!
//! `Throttle` decides what is sent when. The bot dying is `supervisor`'s job.

use std::collections::{HashMap, VecDeque};
use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, OnceLock};
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use poise::serenity_prelude as serenity;
use regex::Regex;
use tokio::sync::mpsc;
use tracing::field::{Field, Visit};
use tracing_subscriber::layer;

/// Alerts waiting for the sender task. More than this at once are only counted.
const QUEUE: usize = 1000;
const SEND_TIMEOUT: Duration = Duration::from_secs(30);

static SENDER: OnceLock<mpsc::Sender<Alert>> = OnceLock::new();
static DROPPED: AtomicU64 = AtomicU64::new(0);

tokio::task_local! {
    /// Set while the sender task runs, so its own errors never become alerts.
    static SENDING: ();
}

#[derive(Debug, Clone)]
struct Alert {
    /// The module that logged it, e.g. `zhenpai::features::remindme`.
    module: String,
    /// The line that logged it, e.g. `src/features/remindme/mod.rs:55`.
    line: Option<String>,
    message: String,
    /// The Discord channel it happened in, from a `channel` field on the log event.
    channel: Option<u64>,
    at: DateTime<Utc>,
}

/// Start sending alerts. Errors logged before this are not sent.
pub fn start(token: &str, owner_id: u64) {
    let (tx, rx) = mpsc::channel(QUEUE);
    if SENDER.set(tx).is_err() {
        return;
    }
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        default_hook(info);
        let message = info.payload_as_str().unwrap_or("(no message)");
        match info.location() {
            Some(at) => tracing::error!("panicked at {at}: {message}"),
            None => tracing::error!("panicked: {message}"),
        }
    }));
    let http = serenity::Http::new(token);
    tokio::spawn(SENDING.scope((), send_alerts(http, serenity::UserId::new(owner_id), rx)));
}

async fn send_alerts(
    http: serenity::Http,
    owner: serenity::UserId,
    mut alerts: mpsc::Receiver<Alert>,
) {
    let mut throttle = Throttle::default();
    let mut tick = tokio::time::interval(Duration::from_secs(15));
    loop {
        tokio::select! {
            Some(alert) = alerts.recv() => {
                if let Some(text) = throttle.report(&alert, Utc::now())
                    && !send(&http, owner, text).await
                {
                    throttle.not_sent(&alert, Utc::now());
                }
            }
            _ = tick.tick() => {
                let dropped = DROPPED.load(Ordering::Relaxed);
                if let Some(text) = throttle.summary(dropped, Utc::now()) {
                    let sent = send(&http, owner, text).await;
                    throttle.summary_done(sent, Utc::now());
                    if sent {
                        DROPPED.fetch_sub(dropped, Ordering::Relaxed);
                    }
                }
            }
        }
    }
}

async fn send(http: &serenity::Http, owner: serenity::UserId, text: String) -> bool {
    let message = serenity::CreateMessage::new().content(text);
    match tokio::time::timeout(SEND_TIMEOUT, owner.direct_message(http, message)).await {
        Ok(Ok(_)) => true,
        Ok(Err(e)) => {
            tracing::warn!("could not DM an alert to the owner: {e}");
            false
        }
        Err(_) => {
            tracing::warn!("could not DM an alert to the owner: timed out");
            false
        }
    }
}

/// Tracing layer that queues ERROR events for the sender task.
pub struct AlertLayer;

impl<S: tracing::Subscriber> layer::Layer<S> for AlertLayer {
    fn on_event(&self, event: &tracing::Event<'_>, _ctx: layer::Context<'_, S>) {
        let meta = event.metadata();
        if *meta.level() != tracing::Level::ERROR || SENDING.try_with(|()| ()).is_ok() {
            return;
        }
        let Some(sender) = SENDER.get() else {
            return;
        };
        let mut fields = Fields::default();
        event.record(&mut fields);
        let line = match (meta.file(), meta.line()) {
            // Paths inside dependencies are long and start with the cargo registry.
            (Some(file), Some(line)) if file.starts_with("src/") => Some(format!("{file}:{line}")),
            _ => None,
        };
        let alert = Alert {
            module: meta.target().to_string(),
            line,
            message: redact(&fields.message),
            channel: fields.channel,
            at: Utc::now(),
        };
        if sender.try_send(alert).is_err() {
            DROPPED.fetch_add(1, Ordering::Relaxed);
        }
    }
}

#[derive(Default)]
struct Fields {
    message: String,
    channel: Option<u64>,
}

impl Visit for Fields {
    fn record_u64(&mut self, field: &Field, value: u64) {
        if field.name() == "channel" {
            self.channel = Some(value);
        } else {
            self.record_debug(field, &value);
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.message.insert_str(0, &format!("{value:?}"));
        } else {
            let _ = write!(self.message, " {}={value:?}", field.name());
        }
    }
}

/// At most this many DMs per `WINDOW`, counting the summary.
const MAX_DMS: usize = 5;
const WINDOW: TimeDelta = TimeDelta::minutes(10);
/// Time from a repeat to the first summary. It doubles after every summary, up
/// to `MAX_INTERVAL`, so an error that never stops is mentioned less and less.
const FIRST_INTERVAL: TimeDelta = TimeDelta::minutes(10);
const MAX_INTERVAL: TimeDelta = TimeDelta::hours(6);
/// Errors the owner hasn't been told about at all never wait longer than this.
const MAX_WAIT_NEW: TimeDelta = TimeDelta::hours(1);
/// Too many different errors at once: only summaries until it has been this long
/// without another new one.
const STORM_QUIET: TimeDelta = TimeDelta::minutes(30);
/// An error not seen for this long counts as new again.
const FORGET: TimeDelta = TimeDelta::hours(6);
const MAX_KINDS: usize = 200;
const SUMMARY_LINES: usize = 8;

/// Decides which alerts to DM. A new kind of error is sent at once; repeats, and
/// anything over the limit, are counted and go into the next summary.
struct Throttle {
    kinds: HashMap<String, Kind>,
    sent: VecDeque<DateTime<Utc>>,
    storm_until: Option<DateTime<Utc>>,
    interval: TimeDelta,
    next_summary: Option<DateTime<Utc>>,
}

struct Kind {
    module: String,
    message: String,
    /// Times it happened since the owner last heard about it.
    pending: u64,
    /// The owner has been told about it at least once.
    reported: bool,
    last_seen: DateTime<Utc>,
}

impl Default for Throttle {
    fn default() -> Self {
        Self {
            kinds: HashMap::new(),
            sent: VecDeque::new(),
            storm_until: None,
            interval: FIRST_INTERVAL,
            next_summary: None,
        }
    }
}

impl Throttle {
    /// Record an alert. Returns the DM to send now, if there should be one.
    fn report(&mut self, alert: &Alert, now: DateTime<Utc>) -> Option<String> {
        self.kinds
            .retain(|_, k| k.pending > 0 || now - k.last_seen < FORGET);
        if self.kinds.is_empty() {
            self.interval = FIRST_INTERVAL;
        }

        let key = self.key(alert);
        if let Some(kind) = self.kinds.get_mut(&key) {
            kind.pending += 1;
            kind.last_seen = now;
            let reported = kind.reported;
            self.schedule_summary(reported, now);
            return None;
        }

        while self.sent.front().is_some_and(|t| now - *t >= WINDOW) {
            self.sent.pop_front();
        }
        // The last slot is kept for the summary.
        let storm =
            self.storm_until.is_some_and(|until| now < until) || self.sent.len() >= MAX_DMS - 1;
        self.kinds.insert(
            key,
            Kind {
                module: alert.module.clone(),
                message: alert.message.clone(),
                pending: storm.into(),
                reported: !storm,
                last_seen: now,
            },
        );
        if storm {
            self.storm_until = Some(now + STORM_QUIET);
            self.schedule_summary(false, now);
            return None;
        }
        self.sent.push_back(now);
        Some(alert_text(alert))
    }

    /// The DM `report` returned could not be sent: put it in the next summary.
    fn not_sent(&mut self, alert: &Alert, now: DateTime<Utc>) {
        let key = self.key(alert);
        if let Some(kind) = self.kinds.get_mut(&key) {
            kind.pending += 1;
            kind.reported = false;
            self.schedule_summary(false, now);
        }
    }

    /// The summary DM, if one is due. Call `summary_done` after trying to send it.
    fn summary(&self, dropped: u64, now: DateTime<Utc>) -> Option<String> {
        if self.next_summary.is_none_or(|due| now < due) {
            return None;
        }
        let mut kinds: Vec<&Kind> = self.kinds.values().filter(|k| k.pending > 0).collect();
        kinds.sort_by_key(|k| (k.reported, std::cmp::Reverse(k.pending)));

        let mut text = String::from("📋 **Error summary**");
        for kind in kinds.iter().take(SUMMARY_LINES) {
            let times = match (kind.reported, kind.pending) {
                (true, 1) => "happened 1 more time".to_string(),
                (true, n) => format!("happened {n} more times"),
                (false, 1) => "new, happened once".to_string(),
                (false, n) => format!("new, happened {n} times"),
            };
            let _ = write!(
                text,
                "\n- {times}, last <t:{}:R>, in {}: `{}`",
                kind.last_seen.timestamp(),
                kind.module,
                truncate(&kind.message.replace(['`', '\n'], " "), 120),
            );
        }
        if kinds.len() > SUMMARY_LINES {
            let _ = write!(
                text,
                "\n- and {} other kinds of error",
                kinds.len() - SUMMARY_LINES
            );
        }
        if dropped > 0 {
            let _ = write!(text, "\n- plus {dropped} more that came too fast to sort");
        }
        text.push_str("\nUse `!logs` for the latest log lines.");
        Some(text)
    }

    fn summary_done(&mut self, sent: bool, now: DateTime<Utc>) {
        self.interval = (self.interval * 2).min(MAX_INTERVAL);
        if !sent {
            self.next_summary = Some(now + self.interval.min(MAX_WAIT_NEW));
            return;
        }
        self.next_summary = None;
        self.sent.push_back(now);
        for kind in self.kinds.values_mut().filter(|k| k.pending > 0) {
            kind.pending = 0;
            kind.reported = true;
        }
    }

    fn schedule_summary(&mut self, reported: bool, now: DateTime<Utc>) {
        let wait = if reported {
            self.interval
        } else {
            self.interval.min(MAX_WAIT_NEW)
        };
        let due = now + wait;
        self.next_summary = Some(self.next_summary.map_or(due, |t| t.min(due)));
    }

    /// Two alerts are the same kind if they come from the same place and differ
    /// only in numbers (ids, counts, ...).
    fn key(&self, alert: &Alert) -> String {
        static NUMBER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d+").unwrap());
        let message = NUMBER.replace_all(&alert.message, "#");
        let key = format!(
            "{} {:?}\n{}",
            alert.module,
            alert.line,
            truncate(&message, 200)
        );
        if self.kinds.len() >= MAX_KINDS && !self.kinds.contains_key(&key) {
            return "other".into();
        }
        key
    }
}

fn alert_text(alert: &Alert) -> String {
    // A panic's message says where it happened; the line that logged it is ours.
    let (title, source) = if alert.message.starts_with("panicked") {
        ("💥 **Panic**", String::new())
    } else {
        let source = alert.line.as_ref().unwrap_or(&alert.module);
        ("⚠️ **Error**", format!("\n-# {source}"))
    };
    let channel = alert
        .channel
        .map(|id| format!(" in <#{id}>"))
        .unwrap_or_default();
    format!(
        "{title}{channel} at <t:{}:T>\n{}{source}",
        alert.at.timestamp(),
        code_block(&truncate(&alert.message, 1500)),
    )
}

pub fn code_block(text: &str) -> String {
    format!("```\n{}\n```", text.replace("```", "'''"))
}

fn truncate(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_string(),
    }
}

/// Remove secrets: the values of environment variables that look like one, and
/// credentials that libraries put in the URLs they mention in errors.
pub fn redact(text: &str) -> String {
    static SECRETS: LazyLock<Vec<String>> = LazyLock::new(|| secret_values(std::env::vars_os()));
    static PATTERNS: LazyLock<[(Regex, &str); 3]> = LazyLock::new(|| {
        [
            (
                Regex::new(r"://[^/\s@]*:[^/\s@]*@").unwrap(),
                "://[redacted]@",
            ),
            (
                Regex::new(r"/(interactions|webhooks)/(\d+)/[\w-]+").unwrap(),
                "/$1/$2/[redacted]",
            ),
            // A Discord bot token.
            (
                Regex::new(r"[\w-]{20,}\.[\w-]{6}\.[\w-]{27,}").unwrap(),
                "[redacted]",
            ),
        ]
    });
    let mut text = text.to_string();
    for secret in SECRETS.iter() {
        text = text.replace(secret, "[redacted]");
    }
    for (pattern, with) in PATTERNS.iter() {
        text = pattern.replace_all(&text, *with).into_owned();
    }
    text
}

fn secret_values(
    vars: impl Iterator<Item = (std::ffi::OsString, std::ffi::OsString)>,
) -> Vec<String> {
    const NAMES: [&str; 5] = ["TOKEN", "KEY", "SECRET", "PASSWORD", "DATABASE_URL"];
    vars.filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
        .filter(|(name, value)| NAMES.iter().any(|n| name.contains(n)) && value.len() >= 8)
        .map(|(_, value)| value)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(seconds: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(1_800_000_000 + seconds, 0).unwrap()
    }

    fn alert(message: &str) -> Alert {
        Alert {
            module: "zhenpai::features::ten_minute_channel".into(),
            line: None,
            message: message.into(),
            channel: None,
            at: at(0),
        }
    }

    /// Feed `message(second)` to a throttle every `step` seconds, like the sender
    /// task does. Returns when each DM was sent, and its text.
    fn simulate(seconds: i64, step: usize, message: impl Fn(i64) -> String) -> Vec<(i64, String)> {
        let mut throttle = Throttle::default();
        let mut dms = Vec::new();
        for s in (0..seconds).step_by(step) {
            if let Some(text) = throttle.report(&alert(&message(s)), at(s)) {
                dms.push((s, text));
            }
            if let Some(text) = throttle.summary(0, at(s)) {
                throttle.summary_done(true, at(s));
                dms.push((s, text));
            }
        }
        dms
    }

    fn assert_within_limit(dms: &[(i64, String)]) {
        for (start, _) in dms {
            let window = start..&(start + WINDOW.num_seconds());
            let n = dms.iter().filter(|(s, _)| window.contains(&s)).count();
            assert!(n <= MAX_DMS, "{n} DMs in the 10 minutes from {start}s");
        }
    }

    #[test]
    fn first_error_is_sent_and_repeats_are_summarised() {
        let mut t = Throttle::default();
        let dm = t.report(&alert("Error sending reminder 12: boom"), at(0));
        assert!(dm.unwrap().contains("Error sending reminder 12: boom"));
        for i in 1..=48 {
            let repeat = alert(&format!("Error sending reminder {i}: boom"));
            assert_eq!(t.report(&repeat, at(i)), None);
        }
        assert_eq!(t.summary(0, at(600)), None, "not due yet");
        let summary = t.summary(0, at(601)).unwrap();
        assert!(summary.contains("happened 48 more times"), "{summary}");
        t.summary_done(true, at(601));
        assert_eq!(t.summary(0, at(100_000)), None, "nothing new to say");
    }

    #[test]
    fn a_different_error_is_sent_at_once() {
        let mut t = Throttle::default();
        assert!(t.report(&alert("a"), at(0)).is_some());
        assert!(t.report(&alert("b"), at(1)).is_some());
        assert!(t.report(&alert("a"), at(2)).is_none());
    }

    #[test]
    fn an_error_that_never_stops_backs_off() {
        // A loop failing every 5 seconds for a day.
        let dms = simulate(86_400, 5, |s| format!("loop failed: {s}"));
        assert_within_limit(&dms);
        assert!((5..=10).contains(&dms.len()), "{} DMs", dms.len());
    }

    #[test]
    fn a_storm_of_different_errors_backs_off() {
        let dms = simulate(86_400, 5, |s| {
            let word: String = s
                .to_string()
                .bytes()
                .map(|b| (b - b'0' + b'a') as char)
                .collect();
            format!("failed: {word}")
        });
        assert_within_limit(&dms);
        assert!(dms.len() <= 4 + 26, "{} DMs", dms.len());
        assert!(dms.iter().all(|(_, text)| text.chars().count() <= 2000));
        assert!(dms[4].1.contains("other kinds of error"), "{}", dms[4].1);
    }

    #[test]
    fn back_to_normal_after_a_storm() {
        let mut t = Throttle::default();
        for (i, m) in ["a", "b", "c", "d"].iter().enumerate() {
            assert!(t.report(&alert(m), at(i as i64)).is_some());
        }
        assert!(t.report(&alert("e"), at(5)).is_none());
        assert!(t.summary(0, at(605)).unwrap().contains("`e`"));
        t.summary_done(true, at(605));
        assert!(t.report(&alert("f"), at(3600)).is_some());
        // Forgotten after hours of silence, so it counts as new.
        assert!(t.report(&alert("a"), at(8 * 3600)).is_some());
    }

    #[test]
    fn an_alert_that_could_not_be_sent_is_in_the_next_summary() {
        let mut t = Throttle::default();
        assert!(t.report(&alert("boom"), at(0)).is_some());
        t.not_sent(&alert("boom"), at(0));
        assert!(
            t.summary(0, at(600))
                .unwrap()
                .contains("new, happened once")
        );
        t.summary_done(false, at(600));
        assert_eq!(t.summary(0, at(601)), None);
        assert!(t.summary(0, at(1800)).unwrap().contains("`boom`"));
    }

    #[test]
    fn long_messages_fit_in_a_dm() {
        let long = "```é".repeat(2000);
        assert!(alert_text(&alert(&long)).chars().count() <= 2000);
        let mut t = Throttle::default();
        for i in 0..50u8 {
            let name = char::from(b'A' + i).to_string();
            t.report(&alert(&format!("{name}{long}")), at(0));
        }
        assert!(t.summary(9, at(600)).unwrap().chars().count() <= 2000);
    }

    #[test]
    fn redacts_secrets() {
        let text = redact(
            "connecting to postgres://zhenpai:hunter2@db.internal:5432/x failed; \
             https://discord.com/api/v10/interactions/123/aW50ZXJ_abc-9/callback",
        );
        assert_eq!(
            text,
            "connecting to postgres://[redacted]@db.internal:5432/x failed; \
             https://discord.com/api/v10/interactions/123/[redacted]/callback"
        );
        let token = format!("{}.{}.{}", "M".repeat(26), "abc-_1", "x".repeat(38));
        assert_eq!(
            redact(&format!("bad token {token}!")),
            "bad token [redacted]!"
        );

        let vars = [
            ("APEX_API_KEY", "abcdef123456"),
            ("PORT", "5757"),
            ("COMMIT_HASH", "0123456789"),
            ("PGPASSWORD", "short"),
        ];
        let vars = vars.iter().map(|(k, v)| (k.into(), v.into()));
        assert_eq!(secret_values(vars), ["abcdef123456"]);
    }
}
