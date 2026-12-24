//! World of Warcraft commands.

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
    if resp.status() != reqwest::StatusCode::OK {
        tracing::error!("WoW token price returned status {}", resp.status());
        ctx.say(format!(
            "Failed to fetch the token price (status {}).",
            resp.status().as_u16()
        ))
        .await?;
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

/// An RFC 3339 timestamp as US Central time, e.g. "2026-07-01 12:00:00 PM CDT".
fn readable_time(iso: &str) -> Result<String, Error> {
    Ok(DateTime::parse_from_rfc3339(iso)?
        .with_timezone(&Chicago)
        .format("%Y-%m-%d %I:%M:%S %p %Z")
        .to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn formats_price_and_update_time() {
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
