//! World of Warcraft commands. Port of cogs/wow.py.

use chrono::DateTime;
use chrono_tz::America::Chicago;
use poise::serenity_prelude as serenity;
use serde_json::Value;

use crate::bot::{Command, Context, Data, Error};

pub fn commands() -> Vec<Command> {
    vec![wowtoken()]
}

pub async fn on_event(
    _ctx: &serenity::Context,
    _event: &serenity::FullEvent,
    _data: &Data,
) -> Result<(), Error> {
    Ok(())
}

pub async fn start(_ctx: &serenity::Context, _data: &Data) {}

const TOKEN_URL: &str = "https://data.wowtoken.app/token/current.json";

/// Get the current price of a WoW token
#[poise::command(discard_spare_arguments, prefix_command)]
async fn wowtoken(ctx: Context<'_>) -> Result<(), Error> {
    let resp = ctx.data().http.get(TOKEN_URL).send().await?;
    // Like the Python bot: any non-200 response is silently ignored.
    if resp.status() != reqwest::StatusCode::OK {
        return Ok(());
    }
    let data: Value = resp.json().await?;
    ctx.say(format_token_message(&data)?).await?;
    Ok(())
}

fn format_token_message(data: &Value) -> Result<String, Error> {
    let price = data
        .get("price_data")
        .and_then(|p| p.get("us"))
        .ok_or("missing price_data.us")?;
    let iso = data
        .get("update_times")
        .and_then(|u| u.get("us"))
        .and_then(Value::as_str)
        .ok_or("missing update_times.us")?;
    let price = match price {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    Ok(format!(
        "WoW token is **{price}**. Last updated at {}",
        readable_time(iso)?
    ))
}

/// `fromisoformat(..).astimezone(America/Chicago).strftime("%Y-%m-%d %I:%M:%S %p %Z")`
fn readable_time(iso: &str) -> Result<String, Error> {
    let parsed = DateTime::parse_from_rfc3339(iso)
        .or_else(|_| DateTime::parse_from_str(iso, "%Y-%m-%dT%H:%M:%S%.f%:z"))?;
    Ok(parsed
        .with_timezone(&Chicago)
        .format("%Y-%m-%d %I:%M:%S %p %Z")
        .to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn formats_like_python() {
        let data = json!({
            "current_time": "2026-11-29T07:28:17+00:00",
            "price_data": {"us": 329170, "eu": 1},
            "update_times": {"us": "2026-11-29T07:23:30+00:00"}
        });
        assert_eq!(
            format_token_message(&data).unwrap(),
            "WoW token is **329170**. Last updated at 2026-11-29 01:23:30 AM CST"
        );
    }

    #[test]
    fn daylight_saving_time() {
        assert_eq!(
            readable_time("2026-07-01T17:00:00+00:00").unwrap(),
            "2026-07-01 12:00:00 PM CDT"
        );
    }

    #[test]
    fn missing_fields_error() {
        assert!(format_token_message(&json!({})).is_err());
    }
}
