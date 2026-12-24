//! Runs the bot as a child process, so that something is still alive to DM the
//! owner when the bot dies, whatever killed it.
//!
//! A deploy stops the container by signalling this process, which is how a
//! crash is told apart from a deploy: if the bot stops and nobody asked this
//! process to stop, it crashed. This process then exits with an error too, and
//! Railway's restart policy starts everything again.

use std::collections::VecDeque;
use std::process::{ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context as _, bail};
use chrono::{DateTime, TimeDelta, Utc};
use poise::serenity_prelude as serenity;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};

use crate::alerts::{code_block, redact};
use crate::config::Config;

/// Output lines quoted in the crash DM.
const TAIL_LINES: usize = 12;
const TAIL_CHARS: usize = 1500;
/// Crashes within this long of the first one update its DM instead of sending
/// another, so a crash loop is one notification.
const CRASH_LOOP: TimeDelta = TimeDelta::hours(1);
const CRASH_PREFIX: &str = "💥 **The bot crashed";

type Tail = Arc<Mutex<VecDeque<String>>>;

/// Run `zhenpai bot` until it stops or this process is told to stop.
pub async fn run(config: Config) -> anyhow::Result<()> {
    let stop = stop_requested();
    tokio::pin!(stop);

    let exe = std::env::current_exe().context("finding the zhenpai binary")?;
    let mut bot = tokio::process::Command::new(exe)
        .arg("bot")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .context("starting the bot process")?;
    let tail = Tail::default();
    let stdout = bot.stdout.take().context("bot stdout")?;
    let stderr = bot.stderr.take().context("bot stderr")?;
    let output = tokio::spawn({
        let tail = tail.clone();
        async move {
            tokio::join!(
                forward(stdout, tokio::io::stdout(), &tail),
                forward(stderr, tokio::io::stderr(), &tail),
            )
        }
    });

    let status = tokio::select! {
        status = bot.wait() => status.context("waiting for the bot process")?,
        () = &mut stop => {
            bot.kill().await.context("stopping the bot process")?;
            return Ok(());
        }
    };
    // Whatever stops the container may signal both processes at once.
    if tokio::time::timeout(Duration::from_millis(500), &mut stop)
        .await
        .is_ok()
    {
        return Ok(());
    }

    // Let the last output through before quoting it.
    let _ = tokio::time::timeout(Duration::from_secs(2), output).await;
    let lines: Vec<String> = tail.lock().unwrap().iter().cloned().collect();
    let report = tokio::time::timeout(
        Duration::from_secs(20),
        report_crash(&config, status, &lines),
    );
    match report.await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => eprintln!("could not DM the crash to the owner: {e}"),
        Err(_) => eprintln!("could not DM the crash to the owner: timed out"),
    }
    bail!("the bot process stopped unexpectedly ({status})")
}

/// Copy the bot's output to ours, remembering the last lines.
async fn forward(from: impl AsyncRead + Unpin, mut to: impl AsyncWrite + Unpin, tail: &Tail) {
    let mut from = BufReader::new(from);
    let mut line = Vec::new();
    while from.read_until(b'\n', &mut line).await.is_ok_and(|n| n > 0) {
        // Keep reading even if ours is closed, or the bot would block on a full pipe.
        let _ = to.write_all(&line).await;
        let _ = to.flush().await;
        let text = String::from_utf8_lossy(&line).trim_end().to_string();
        if !text.is_empty() {
            let mut tail = tail.lock().unwrap();
            if tail.len() == TAIL_LINES {
                tail.pop_front();
            }
            tail.push_back(text);
        }
        line.clear();
    }
}

/// Resolves when this process is asked to stop (SIGTERM from Railway, or Ctrl-C).
async fn stop_requested() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut terminate) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = terminate.recv() => {}
                _ = tokio::signal::ctrl_c() => {}
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}

/// DM the owner about a crash, or update the DM about the crash loop it is part of.
async fn report_crash(
    config: &Config,
    status: ExitStatus,
    lines: &[String],
) -> Result<(), serenity::Error> {
    let http = serenity::Http::new(&config.discord_bot_token);
    let owner = serenity::UserId::new(config.owner_id);
    let dm = owner.create_dm_channel(&http).await?;
    let now = Utc::now();

    // The DM history is the only thing that outlives a restart. If it can't be
    // read, an extra DM is better than none.
    let recent = dm
        .messages(&http, serenity::GetMessages::new().limit(20))
        .await
        .unwrap_or_default();
    let details = crash_details(&config.commit_hash, &status.to_string(), lines);
    let earlier = recent.into_iter().find_map(|m| {
        let first = *m.timestamp;
        let count = crash_count(&m.content).filter(|_| m.author.bot && now - first < CRASH_LOOP)?;
        Some((m, first, count))
    });
    match earlier {
        Some((mut message, first, count)) => {
            let text = format!("{}\n{details}", crash_title(count + 1, first, now));
            message
                .edit(&http, serenity::EditMessage::new().content(text))
                .await
        }
        None => {
            let text = format!("{}\n{details}", crash_title(1, now, now));
            dm.say(&http, text).await.map(|_| ())
        }
    }
}

fn crash_title(count: u32, first: DateTime<Utc>, last: DateTime<Utc>) -> String {
    let (first, last) = (first.timestamp(), last.timestamp());
    if count == 1 {
        format!("{CRASH_PREFIX}** at <t:{last}:T>. Railway should restart it.")
    } else {
        format!("{CRASH_PREFIX} {count} times** since <t:{first}:T>, last at <t:{last}:T>.")
    }
}

/// How many crashes a DM written by `crash_title` stands for.
fn crash_count(message: &str) -> Option<u32> {
    let rest = message.strip_prefix(CRASH_PREFIX)?;
    if rest.starts_with("**") {
        return Some(1);
    }
    rest.split_whitespace().next()?.parse().ok()
}

fn crash_details(commit: &str, status: &str, lines: &[String]) -> String {
    let output = redact(&lines.join("\n"));
    let skip = output.chars().count().saturating_sub(TAIL_CHARS);
    let output: String = output.chars().skip(skip).collect();
    let output = if output.is_empty() {
        "(no output)"
    } else {
        &output
    };
    format!("{}\n-# {status}, commit {commit}", code_block(output))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_crashes_from_the_dm() {
        let now = Utc::now();
        assert_eq!(crash_count(&crash_title(1, now, now)), Some(1));
        assert_eq!(crash_count(&crash_title(2, now, now)), Some(2));
        assert_eq!(crash_count(&crash_title(10, now, now)), Some(10));
        assert_eq!(crash_count("⚠️ **Error** at"), None);
    }

    #[test]
    fn crash_dm_fits_and_keeps_the_end_of_the_output() {
        let lines: Vec<String> = (0..TAIL_LINES)
            .map(|i| format!("{i} {}", "x".repeat(5000)))
            .chain(["the actual reason".to_string()])
            .collect();
        let text = crash_details(&"a".repeat(40), "exit status: 101", &lines);
        assert!(text.contains("the actual reason"));
        assert!(text.chars().count() < 1800);
        assert!(crash_details("abc", "signal: 9 (SIGKILL)", &[]).contains("(no output)"));
    }

    #[tokio::test]
    async fn forwards_output_and_keeps_the_last_lines() {
        let input: String = (0..100).map(|i| format!("line {i}\n")).collect();
        let (mut out, tail) = (Vec::new(), Tail::default());
        forward(input.as_bytes(), &mut out, &tail).await;
        assert_eq!(out, input.as_bytes());
        let tail = tail.lock().unwrap();
        assert_eq!(tail.len(), TAIL_LINES);
        assert_eq!(tail.back().unwrap(), "line 99");
    }
}
