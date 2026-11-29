//! Admin commands for managing the bot. Port of cogs/admin.py.
//!
//! load_cog / unload_cog are not ported: Rust has no runtime extension loading.

use poise::serenity_prelude as serenity;

use crate::bot::{Command, Context, Data, Error};

pub fn commands() -> Vec<Command> {
    vec![debug(), servers(), change_status(), logs(), sync()]
}

pub async fn on_event(
    _ctx: &serenity::Context,
    _event: &serenity::FullEvent,
    _data: &Data,
) -> Result<(), Error> {
    Ok(())
}

pub async fn start(_ctx: &serenity::Context, _data: &Data) {}

/// Library versions shown by `!debug` (in place of the discord.py version).
const LIBRARY_VERSIONS: &str = "poise 0.7.1, serenity 0.12.5";

const DISCORD_MESSAGE_LIMIT: usize = 2000;

#[poise::command(discard_spare_arguments, prefix_command, owners_only, hide_in_help)]
async fn debug(ctx: Context<'_>) -> Result<(), Error> {
    let data = ctx.data();
    let now = chrono::Local::now();
    let user = ctx.cache().current_user().tag();
    let message = [
        format!("Logged in as: {user}"),
        format!("Library versions: {LIBRARY_VERSIONS}"),
        format!("Commit hash: {}", data.config.commit_hash),
        format!("Server time: {}", now.format("%Y-%m-%d %H:%M:%S%.6f")),
        format!("Bot uptime: {}", python_timedelta(now - data.start_time)),
    ];
    tracing::info!("Debug command used.");
    ctx.say(message.join("\n")).await?;
    Ok(())
}

#[poise::command(discard_spare_arguments, prefix_command, owners_only, hide_in_help)]
async fn servers(ctx: Context<'_>) -> Result<(), Error> {
    let cache = ctx.cache();
    let lines: Vec<String> = cache
        .guilds()
        .into_iter()
        .map(|id| {
            let name = cache.guild(id).map(|g| g.name.clone()).unwrap_or_default();
            format!("{name} ({id})")
        })
        .collect();
    ctx.say(lines.join("\n")).await?;
    Ok(())
}

#[poise::command(discard_spare_arguments, prefix_command, owners_only, hide_in_help)]
async fn change_status(ctx: Context<'_>, message: String) -> Result<(), Error> {
    ctx.serenity_context()
        .set_activity(Some(serenity::ActivityData::playing(message)));
    ctx.say("Status successfully changed.").await?;
    Ok(())
}

/// Recent log lines (the Python bot tailed info.log; this reads the in-memory buffer).
#[poise::command(discard_spare_arguments, prefix_command, owners_only, hide_in_help)]
async fn logs(ctx: Context<'_>, lines: Option<u32>) -> Result<(), Error> {
    let lines = crate::logbuf::tail(lines.filter(|&n| n > 0).unwrap_or(20) as usize);
    // yaml formatting for some random colorations :shrug:
    ctx.say(yaml_block(&lines, DISCORD_MESSAGE_LIMIT)).await?;
    Ok(())
}

/// Wrap lines in a ```yaml block, dropping the oldest lines (and truncating a
/// single overlong line) so the whole message fits in `limit` characters.
fn yaml_block(lines: &[String], limit: usize) -> String {
    const OPEN: &str = "```yaml\n";
    const CLOSE: &str = "```";
    let budget = limit - OPEN.len() - CLOSE.len();

    let mut kept: Vec<&str> = Vec::new();
    let mut used = 0;
    for line in lines.iter().rev() {
        let cost = line.chars().count() + 1; // + newline
        if used + cost > budget {
            if kept.is_empty() {
                // A single line longer than the budget: keep its tail.
                let chars: Vec<char> = line.chars().collect();
                let start = chars.len().saturating_sub(budget - 1);
                return format!(
                    "{OPEN}{}\n{CLOSE}",
                    chars[start..].iter().collect::<String>()
                );
            }
            break;
        }
        used += cost;
        kept.push(line);
    }
    kept.reverse();
    let mut body = String::new();
    for line in kept {
        body.push_str(line);
        body.push('\n');
    }
    format!("{OPEN}{body}{CLOSE}")
}

/// Syncs the slash commands with the given guild
///
/// Like discord.py's `tree.sync(guild=...)`: without `copy` only guild-specific
/// commands are synced, and this bot has none, so it clears the guild's
/// commands. With `copy`, all commands are registered to the guild.
#[poise::command(
    discard_spare_arguments,
    prefix_command,
    owners_only,
    hide_in_help,
    guild_only,
    subcommands("sync_global")
)]
async fn sync(ctx: Context<'_>, guild_id: Option<u64>, copy: Option<bool>) -> Result<(), Error> {
    let guild = match guild_id {
        Some(id) if id != 0 => serenity::GuildId::new(id),
        _ => ctx.guild_id().ok_or("sync used outside a guild")?,
    };
    let builders = if copy.unwrap_or(false) {
        poise::builtins::create_application_commands(&ctx.framework().options().commands)
    } else {
        Vec::new()
    };
    let synced = guild.set_commands(ctx, builders).await?;
    ctx.say(format!("Successfully synced {} commands", synced.len()))
        .await?;
    Ok(())
}

/// Syncs the commands globally
#[poise::command(
    discard_spare_arguments,
    prefix_command,
    owners_only,
    hide_in_help,
    rename = "global"
)]
async fn sync_global(ctx: Context<'_>) -> Result<(), Error> {
    let builders =
        poise::builtins::create_application_commands(&ctx.framework().options().commands);
    let synced = serenity::Command::set_global_commands(ctx, builders).await?;
    ctx.say(format!("Successfully synced {} commands", synced.len()))
        .await?;
    Ok(())
}

/// Python's `str(timedelta)`: `[D day[s], ]H:MM:SS[.ffffff]`.
fn python_timedelta(d: chrono::TimeDelta) -> String {
    let total_us = d.num_microseconds().unwrap_or(i64::MAX);
    let (days, rem_us) = (
        total_us.div_euclid(86_400_000_000),
        total_us.rem_euclid(86_400_000_000),
    );
    let secs = rem_us / 1_000_000;
    let micros = rem_us % 1_000_000;
    let (h, m, s) = (secs / 3600, (secs % 3600) / 60, secs % 60);
    let mut out = String::new();
    if days != 0 {
        let unit = if days.abs() == 1 { "day" } else { "days" };
        out.push_str(&format!("{days} {unit}, "));
    }
    out.push_str(&format!("{h}:{m:02}:{s:02}"));
    if micros != 0 {
        out.push_str(&format!(".{micros:06}"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeDelta;

    #[test]
    fn timedelta_matches_python() {
        assert_eq!(python_timedelta(TimeDelta::seconds(0)), "0:00:00");
        assert_eq!(python_timedelta(TimeDelta::seconds(3723)), "1:02:03");
        assert_eq!(
            python_timedelta(TimeDelta::seconds(86_400 + 5) + TimeDelta::microseconds(42)),
            "1 day, 0:00:05.000042"
        );
        assert_eq!(
            python_timedelta(TimeDelta::days(3) + TimeDelta::hours(25)),
            "4 days, 1:00:00"
        );
    }

    #[test]
    fn yaml_block_fits_limit() {
        let lines: Vec<String> = (0..500)
            .map(|i| format!("line number {i:04} with some text"))
            .collect();
        let out = yaml_block(&lines, 2000);
        assert!(out.chars().count() <= 2000);
        assert!(out.starts_with("```yaml\n") && out.ends_with("```"));
        assert!(out.contains("line number 0499"), "newest line kept");
        assert!(!out.contains("line number 0000"), "oldest dropped");

        let short = vec!["a".to_string(), "b".to_string()];
        assert_eq!(yaml_block(&short, 2000), "```yaml\na\nb\n```");
        assert_eq!(yaml_block(&[], 2000), "```yaml\n```");

        let huge = vec!["x".repeat(5000)];
        assert!(yaml_block(&huge, 2000).chars().count() <= 2000);
    }
}
