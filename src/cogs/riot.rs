//! Commands for Riot Games TFT stats (port of cogs/riot/riot.py).

use poise::serenity_prelude as serenity;
use serde_json::Value;
use serenity::{CreateEmbed, CreateEmbedFooter, EditMessage};

use crate::bot::{Command, Context, Data, Error};

/// (riot name, tag)
const TFT_SUMMONERS: &[(&str, &str)] = &[
    ("yukiho", "yuki"),
    ("Sunjoy", "CFA"),
    ("headiesbro", "NA1"),
    ("Prab", "0824"),
    ("charles", "chill"),
    // ("TripleAKGF", "NA1"),
    // ("flatgirlsrcute", "UB3"),
    ("Juqex", "MaldU"),
    ("trashahhnih", "trash"),
    // ("cutefatboy", "frick"),
    // ("Coolkids", "NA1"),
    ("ycxna", "NA1"),
];

const REGION: &str = "na1";
const TFT_SET_NUMBER: u32 = 16;
const RANKED_QUEUE: i64 = 1100;
/// discord.Color.blue()
const BLUE: u32 = 0x3498DB;

pub fn commands() -> Vec<Command> {
    vec![tft()]
}

pub async fn on_event(
    _ctx: &serenity::Context,
    _event: &serenity::FullEvent,
    _data: &Data,
) -> Result<(), Error> {
    Ok(())
}

pub async fn start(_ctx: &serenity::Context, _data: &Data) {}

#[derive(Debug, Clone, PartialEq)]
struct TftData {
    /// `[division, LP]`, e.g. `["PLATINUM I", 92]`.
    ranked_league: Value,
    games: i64,
    /// LP gained/lost over the last 2 days of ranked games.
    l2dlp: i64,
}

async fn fetch_tft_data(data: &Data, name: &str, tag: &str) -> Option<TftData> {
    let Some(base_url) = data.config.tft_tools_base_url.as_deref() else {
        tracing::error!(
            "Error fetching TFT data for {name}#{tag}: TFT_TOOLS_BASE_URL is not configured"
        );
        return None;
    };
    let set_param = TFT_SET_NUMBER * 10;
    let api_url = format!("{base_url}/player/stats2/{REGION}/{name}/{tag}/{set_param}/50");

    let resp = match data.http.get(&api_url).send().await {
        Ok(r) => r,
        Err(e) => {
            tracing::error!("Error fetching TFT data for {name}#{tag}: {e}");
            return None;
        }
    };
    if resp.status() != reqwest::StatusCode::OK {
        tracing::error!(
            "Failed to fetch TFT data for {name}#{tag} from tft.tools (status {})",
            resp.status().as_u16()
        );
        return None;
    }
    tracing::info!("fetching for {name}#{tag}");
    let json: Value = match resp.json().await {
        Ok(v) => v,
        Err(e) => {
            tracing::error!("Error fetching TFT data for {name}#{tag}: {e}");
            return None;
        }
    };
    tracing::info!("done fetching for {name}#{tag}");

    let now_ms = chrono::Utc::now().timestamp_millis() as f64;
    let parsed = parse_tft_data(&json, now_ms);
    if parsed.is_none() {
        tracing::error!("Error fetching TFT data for {name}#{tag}: unexpected response shape");
    }
    parsed
}

/// Python's `d.get(key, {})` chain: a missing key gives the default, a
/// present non-object makes the next `.get` fail (`None`).
fn get_obj<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    static EMPTY: std::sync::LazyLock<Value> =
        std::sync::LazyLock::new(|| Value::Object(Default::default()));
    match v.get(key) {
        None => Some(&EMPTY),
        Some(inner @ Value::Object(_)) => Some(inner),
        Some(_) => None,
    }
}

fn parse_tft_data(json: &Value, now_ms: f64) -> Option<TftData> {
    if !json.is_object() {
        return None;
    }
    let ranked_league = get_obj(json, "playerInfo")?
        .get("rankedLeague")
        .cloned()
        .unwrap_or(Value::Array(vec![]));

    let games = get_obj(get_obj(json, "queueSeasonStats")?, "1100")?
        .get("games")
        .and_then(Value::as_i64)
        .unwrap_or(0);

    let two_days_ago_ms = now_ms - (2.0 * 24.0 * 60.0 * 60.0 * 1000.0);
    let l2dlp = json
        .get("matches")
        .and_then(Value::as_array)
        .map(|matches| {
            matches
                .iter()
                .filter(|m| m.get("queueId").and_then(Value::as_i64) == Some(RANKED_QUEUE))
                .filter(|m| {
                    m.get("dateTime").and_then(Value::as_f64).unwrap_or(0.0) >= two_days_ago_ms
                })
                .map(|m| m.get("lpDiff").and_then(Value::as_i64).unwrap_or(0))
                .sum()
        })
        .unwrap_or(0);

    Some(TftData {
        ranked_league,
        games,
        l2dlp,
    })
}

/// Python's str.capitalize().
fn capitalize(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => first
            .to_uppercase()
            .chain(chars.flat_map(char::to_lowercase))
            .collect(),
        None => String::new(),
    }
}

/// Python `str()` of a JSON number or string (`92` stays `92`, `92.5` stays `92.5`).
fn py_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => "None".into(),
        other => other.to_string(),
    }
}

/// `(division, lp)` when `ranked_league` is a ranked `[division, LP]` pair.
fn division_and_lp(ranked_league: &Value) -> Option<(&str, &Value)> {
    let pair = ranked_league.as_array().filter(|a| a.len() == 2)?;
    let division = pair[0]
        .as_str()
        .filter(|d| !d.is_empty() && *d != "UNRANKED")?;
    Some((division, &pair[1]))
}

/// The rank string without formatting, e.g. "Platinum I (92 LP)".
fn get_rank_string(ranked_league: &Value) -> String {
    let Some((division, lp)) = division_and_lp(ranked_league) else {
        return "Unranked".to_string();
    };
    let parts: Vec<&str> = division.split_whitespace().collect();
    let tier = parts.first().copied().unwrap_or(division);
    let lp = py_str(lp);

    // Master, Grandmaster and Challenger have no divisions.
    if ["MASTER", "GRANDMASTER", "CHALLENGER"].contains(&tier.to_uppercase().as_str()) {
        return format!("{} ({lp} LP)", capitalize(tier));
    }
    let formatted = match parts.get(1) {
        Some(roman) => format!("{} {}", capitalize(tier), roman.to_uppercase()),
        None => capitalize(tier),
    };
    format!("{formatted} ({lp} LP)")
}

/// One aligned row of the table.
fn format_rank(player: &TftData, riot_name: &str, name_width: usize, rank_width: usize) -> String {
    let rank_str = get_rank_string(&player.ranked_league);
    let name_part = format!("{:<w$}", format!("{riot_name}:"), w = name_width + 2);
    let rank_part = format!("{rank_str:<w$}", w = rank_width + 2);
    let games_part = if player.games >= 0 {
        format!("{:>3} games", player.games)
    } else {
        String::new()
    };
    let l2dlp_part = format!("  {:+4} LP", player.l2dlp);
    format!("{name_part}{rank_part}{games_part}{l2dlp_part}")
        .trim_end()
        .to_string()
}

fn tier_value(tier: &str) -> i64 {
    match tier {
        "CHALLENGER" => 10,
        "GRANDMASTER" => 9,
        "MASTER" => 8,
        "DIAMOND" => 7,
        "EMERALD" => 6,
        "PLATINUM" => 5,
        "GOLD" => 4,
        "SILVER" => 3,
        "BRONZE" => 2,
        "IRON" => 1,
        _ => 0,
    }
}

fn rank_value(rank: &str) -> i64 {
    match rank {
        "I" => 4,
        "II" => 3,
        "III" => 2,
        "IV" => 1,
        _ => 0,
    }
}

/// (tier, division, LP) for sorting, highest first.
fn sort_key(ranked_league: &Value) -> (i64, i64, f64) {
    let Some((division, lp)) = division_and_lp(ranked_league) else {
        return (0, 0, 0.0);
    };
    let upper = division.to_uppercase();
    let parts: Vec<&str> = upper.split_whitespace().collect();
    let tier = parts.first().copied().unwrap_or("UNRANKED");
    let rank = parts.get(1).copied().unwrap_or("");
    (
        tier_value(tier),
        rank_value(rank),
        lp.as_f64().unwrap_or(0.0),
    )
}

/// The leaderboard text for the players that fetched successfully, in input order.
fn leaderboard(mut players: Vec<(String, TftData)>) -> String {
    // Highest rank first; equal ranks keep their list order (stable sort, like Python).
    players.sort_by(|(_, a), (_, b)| {
        sort_key(&b.ranked_league)
            .partial_cmp(&sort_key(&a.ranked_league))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    if players.is_empty() {
        return "No players found".to_string();
    }
    let name_width = players
        .iter()
        .map(|(n, _)| n.chars().count())
        .max()
        .unwrap_or(10);
    let rank_width = players
        .iter()
        .map(|(_, d)| get_rank_string(&d.ranked_league).chars().count())
        .max()
        .unwrap_or(20);
    let rows: Vec<String> = players
        .iter()
        .map(|(name, d)| format_rank(d, name, name_width, rank_width))
        .collect();
    format!("```\n{}\n```", rows.join("\n"))
}

/// Get TFT ranks for all friend
#[poise::command(discard_spare_arguments, prefix_command)]
async fn tft(ctx: Context<'_>) -> Result<(), Error> {
    let handle = ctx.say("Fetching tft stats...").await?;

    let mut players = Vec::new();
    for (riot_name, tag) in TFT_SUMMONERS {
        match fetch_tft_data(ctx.data(), riot_name, tag).await {
            Some(d) => players.push((riot_name.to_string(), d)),
            None => tracing::warn!("Failed to fetch data for {riot_name}#{tag}"),
        }
    }

    let embed = CreateEmbed::new()
        .description(leaderboard(players))
        .color(BLUE)
        .footer(CreateEmbedFooter::new("LP change is from last 48 hours"));

    // Replace the "Fetching..." text with the embed.
    let mut message = handle.into_message().await?;
    message
        .edit(ctx, EditMessage::new().content("").embed(embed))
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn data(league: Value, games: i64, l2dlp: i64) -> TftData {
        TftData {
            ranked_league: league,
            games,
            l2dlp,
        }
    }

    #[test]
    fn parses_api_payload() {
        let now_ms = 1_800_000_000_000.0;
        let day = 24.0 * 60.0 * 60.0 * 1000.0;
        let payload = json!({
            "playerInfo": {"rankedLeague": ["PLATINUM I", 92]},
            "queueSeasonStats": {"1100": {"games": 57}},
            "matches": [
                {"queueId": 1100, "dateTime": now_ms - 0.5 * day, "lpDiff": 30},
                {"queueId": 1100, "dateTime": now_ms - 1.9 * day, "lpDiff": -12},
                {"queueId": 1100, "dateTime": now_ms - 2.1 * day, "lpDiff": 99},
                {"queueId": 1090, "dateTime": now_ms - 0.1 * day, "lpDiff": 50},
            ],
        });
        assert_eq!(
            parse_tft_data(&payload, now_ms),
            Some(data(json!(["PLATINUM I", 92]), 57, 18))
        );
    }

    #[test]
    fn missing_sections_default() {
        assert_eq!(parse_tft_data(&json!({}), 0.0), Some(data(json!([]), 0, 0)));
        // A null section makes Python's chained .get() raise, so the player is skipped.
        assert_eq!(parse_tft_data(&json!({"playerInfo": null}), 0.0), None);
    }

    #[test]
    fn rank_strings() {
        assert_eq!(
            get_rank_string(&json!(["PLATINUM I", 92])),
            "Platinum I (92 LP)"
        );
        assert_eq!(
            get_rank_string(&json!(["MASTER I", 199])),
            "Master (199 LP)"
        );
        assert_eq!(
            get_rank_string(&json!(["grandmaster i", 500])),
            "Grandmaster (500 LP)"
        );
        assert_eq!(get_rank_string(&json!(["UNRANKED", 0])), "Unranked");
        assert_eq!(get_rank_string(&json!([])), "Unranked");
        assert_eq!(get_rank_string(&json!(["GOLD", 10])), "Gold (10 LP)");
    }

    #[test]
    fn row_formatting_matches_python() {
        // Expected strings produced by the Python format_rank for the same inputs.
        assert_eq!(
            format_rank(&data(json!(["PLATINUM I", 92]), 57, 18), "yukiho", 8, 18),
            "yukiho:   Platinum I (92 LP)   57 games   +18 LP"
        );
        assert_eq!(
            format_rank(&data(json!([]), 3, -5), "ab", 2, 8),
            "ab: Unranked    3 games    -5 LP"
        );
        assert_eq!(
            format_rank(&data(json!([]), 0, 0), "ab", 2, 8),
            "ab: Unranked    0 games    +0 LP"
        );
    }

    #[test]
    fn sorting_highest_first_and_stable() {
        let players = vec![
            ("a".to_string(), data(json!(["GOLD II", 50]), 1, 0)),
            ("b".to_string(), data(json!(["MASTER I", 10]), 1, 0)),
            ("c".to_string(), data(json!(["GOLD I", 0]), 1, 0)),
            ("d".to_string(), data(json!([]), 1, 0)),
            ("e".to_string(), data(json!(["GOLD II", 50]), 1, 0)),
        ];
        let text = leaderboard(players);
        let order: Vec<char> = text
            .lines()
            .filter_map(|l| l.chars().next())
            .filter(|c| c.is_ascii_lowercase())
            .collect();
        assert_eq!(order, vec!['b', 'c', 'a', 'e', 'd']);
        assert!(text.starts_with("```\n") && text.ends_with("\n```"));
        assert_eq!(leaderboard(vec![]), "No players found");
    }

    #[test]
    fn capitalize_like_python() {
        assert_eq!(capitalize("PLATINUM"), "Platinum");
        assert_eq!(capitalize("gold"), "Gold");
        assert_eq!(capitalize(""), "");
    }
}
