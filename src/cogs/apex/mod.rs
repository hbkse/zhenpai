//! Commands for Apex Legends (port of cogs/apex/).

mod embeds;
mod players;

use poise::CreateReply;
use poise::serenity_prelude as serenity;
use serde_json::Value;

use crate::bot::{Command, Context, Data, Error};
use players::{DEFAULT_PLAYERS, Fetch, PlayerInfo};

const API_URL: &str = "https://api.mozambiquehe.re/maprotation?version=2";

pub fn commands() -> Vec<Command> {
    vec![map(), split(), playing()]
}

pub async fn on_event(
    _ctx: &serenity::Context,
    _event: &serenity::FullEvent,
    _data: &Data,
) -> Result<(), Error> {
    Ok(())
}

pub async fn start(_ctx: &serenity::Context, _data: &Data) {}

#[poise::command(discard_spare_arguments, prefix_command)]
async fn map(ctx: Context<'_>) -> Result<(), Error> {
    let Some(api_key) = ctx.data().config.apex_api_key.clone() else {
        ctx.say("APEX_API_KEY is not configured.").await?;
        return Ok(());
    };

    let resp = match ctx
        .data()
        .http
        .get(API_URL)
        .header("Authorization", api_key)
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => {
            tracing::error!("Error fetching Apex map rotation: {e}");
            ctx.say("Error fetching map rotation.").await?;
            return Ok(());
        }
    };
    if resp.status() != reqwest::StatusCode::OK {
        ctx.say(format!(
            "Failed to fetch map rotation (status {}).",
            resp.status().as_u16()
        ))
        .await?;
        return Ok(());
    }
    let data: Value = match resp.json().await {
        Ok(v) => v,
        Err(e) => {
            tracing::error!("Error fetching Apex map rotation: {e}");
            ctx.say("Error fetching map rotation.").await?;
            return Ok(());
        }
    };

    let now = chrono::Utc::now().timestamp();
    ctx.say(map_message(&data, now)).await?;
    Ok(())
}

/// The reply for a map-rotation payload, given the current unix time.
fn map_message(data: &Value, now: i64) -> String {
    let ranked = data.get("ranked").unwrap_or(&Value::Null);
    let current = ranked.get("current").unwrap_or(&Value::Null);
    let next = ranked.get("next").unwrap_or(&Value::Null);

    let map_name = |v: &Value| match v.get("map") {
        Some(Value::String(s)) if !s.is_empty() => s.clone(),
        _ => "Unknown".to_string(),
    };
    let current_map = map_name(current);
    let next_map = map_name(next);

    let remaining = match current.get("remainingSecs").and_then(Value::as_i64) {
        Some(secs) => secs,
        None => match current.get("end").and_then(Value::as_i64) {
            Some(end) => (end - now).max(0),
            None => 0,
        },
    };
    // Python floor division and modulo.
    let hours = remaining.div_euclid(3600);
    let minutes = remaining.rem_euclid(3600).div_euclid(60);

    format!(
        "Current ranked map is **{current_map}** for **{hours} hours {minutes} minutes**. \
         Next map is **{next_map}**."
    )
}

/// Get the countdown to the next Apex Legends season/split
#[poise::command(discard_spare_arguments, prefix_command)]
async fn split(ctx: Context<'_>) -> Result<(), Error> {
    ctx.say("Couldn't find a programatic way to do this")
        .await?;
    Ok(())
}

/// Check which players are currently in game
#[poise::command(discard_spare_arguments, prefix_command)]
async fn playing(ctx: Context<'_>) -> Result<(), Error> {
    let Some(api_key) = ctx.data().config.apex_api_key.clone() else {
        ctx.say("APEX_API_KEY is not configured.").await?;
        return Ok(());
    };

    let total = DEFAULT_PLAYERS.len();
    let mut in_game: Vec<PlayerInfo> = Vec::new();
    let mut online: Vec<PlayerInfo> = Vec::new();

    let message = ctx
        .send(CreateReply::default().embed(embeds::progress_embed(0, total)))
        .await?;

    for (i, uid) in DEFAULT_PLAYERS.iter().enumerate() {
        tracing::debug!("Fetching data for player UID {uid} ({}/{total})", i + 1);
        match players::fetch_player_data(&ctx.data().http, &api_key, uid).await {
            Fetch::NotFound => tracing::warn!("No data returned for player UID {uid}"),
            Fetch::Error(msg) => tracing::warn!("API error for player UID {uid}: {msg}"),
            Fetch::Data(data) if players::is_unusable(&data) => {
                tracing::warn!("API error for player UID {uid}")
            }
            Fetch::Data(data) => {
                let info = players::parse_player_info(&data, uid);
                match info.status.as_str() {
                    "in_game" => in_game.push(info),
                    "online" | "invite" => online.push(info),
                    _ => {}
                }
            }
        }
        // Progress counts every processed player, whatever happened to it.
        // If the edit fails (message deleted, missing perms) carry on silently.
        let _ = message
            .edit(
                ctx,
                CreateReply::default().embed(embeds::progress_embed(i + 1, total)),
            )
            .await;
    }

    if let Err(e) = message
        .edit(
            ctx,
            CreateReply::default().embed(embeds::playing_embed(&in_game, &online)),
        )
        .await
    {
        tracing::error!("Error creating/sending embed: {e}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn map_with_remaining_secs() {
        let data = json!({"ranked": {
            "current": {"map": "Olympus", "remainingSecs": 3 * 3600 + 25 * 60 + 9},
            "next": {"map": "Kings Canyon"}
        }});
        assert_eq!(
            map_message(&data, 0),
            "Current ranked map is **Olympus** for **3 hours 25 minutes**. Next map is **Kings Canyon**."
        );
    }

    #[test]
    fn map_falls_back_to_end_timestamp() {
        let data = json!({"ranked": {"current": {"map": "Olympus", "end": 10_000}, "next": {}}});
        assert_eq!(
            map_message(&data, 10_000 - 3700),
            "Current ranked map is **Olympus** for **1 hours 1 minutes**. Next map is **Unknown**."
        );
        // An end in the past clamps to zero.
        assert!(map_message(&data, 20_000).contains("**0 hours 0 minutes**"));
    }

    #[test]
    fn map_missing_everything() {
        assert_eq!(
            map_message(&json!({}), 0),
            "Current ranked map is **Unknown** for **0 hours 0 minutes**. Next map is **Unknown**."
        );
    }
}
