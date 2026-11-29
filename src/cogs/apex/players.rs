//! Port of cogs/apex/players.py.

use serde_json::Value;

const PLAYER_STATUS_URL: &str = "https://api.mozambiquehe.re/bridge?version=5&platform=PC&uid=";

/// Origin UIDs. Be mindful of rate limits if this list grows.
pub const DEFAULT_PLAYERS: &[&str] = &[
    "2411561527",        // Kanav
    "2264348150",        // Zaporteza
    "1006917456785",     // curryman
    "1000111915477",     // pp
    "2310441224",        // B1LL
    "76561197984898546", // firechuong
    "1007843832232",     // sam100
    "1003694528166",     // ImARailgun
    "1009818857089",     // NotHeartbreaker
    "1009688142777",     // Th3PinoyDragon
    "2411660248",        // Real_Life_Decoy
    "1011551048572",     // genzbossandamini
    "1013320161195",     // ratgodx
    "1011048414851",     // ugly
    "2348641801",        // AqukinnMaster
    "2256395518",        // GaryBenton
    "1000297188679",     // keke
];

/// What fetching one player produced.
#[derive(Debug)]
pub enum Fetch {
    /// HTTP 404: unknown player.
    NotFound,
    /// Rate limit, other HTTP status, network or JSON error.
    Error(String),
    Data(Value),
}

pub async fn fetch_player_data(http: &reqwest::Client, api_key: &str, player_uid: &str) -> Fetch {
    let url = format!("{PLAYER_STATUS_URL}{player_uid}");
    tracing::debug!("Making API request to {url} for player UID {player_uid}");
    let resp = match http.get(&url).header("Authorization", api_key).send().await {
        Ok(r) => r,
        Err(e) => {
            tracing::error!("Network error fetching player data for UID {player_uid}: {e}");
            return Fetch::Error(e.to_string());
        }
    };
    match resp.status().as_u16() {
        404 => {
            tracing::info!("Player UID {player_uid} not found");
            Fetch::NotFound
        }
        429 => {
            tracing::warn!("Rate limited for player UID {player_uid} (429)");
            Fetch::Error("API rate limit exceeded".into())
        }
        200 => match resp.json::<Value>().await {
            Ok(v) => Fetch::Data(v),
            Err(e) => {
                tracing::error!("Network error fetching player data for UID {player_uid}: {e}");
                Fetch::Error(e.to_string())
            }
        },
        status => {
            tracing::warn!("HTTP error for player UID {player_uid} (status {status})");
            Fetch::Error(format!("HTTP {status}"))
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PlayerInfo {
    pub player_name: String,
    pub rank_label: String,
    pub rank_score: i64,
    pub legend: String,
    /// "in_game", "online", "invite", "offline", or the API's other currentState values.
    pub status: String,
}

/// Python's `str(value)` for a JSON value.
fn py_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        other => other.to_string(),
    }
}

/// Python truthiness for a JSON value.
fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

fn as_int(v: &Value) -> i64 {
    v.as_i64()
        .or_else(|| v.as_f64().map(|f| f as i64))
        .unwrap_or(0)
}

/// `data.get(key, {})`, treating a non-object as empty.
fn obj<'a>(v: &'a Value, key: &str) -> &'a Value {
    static EMPTY: Value = Value::Null;
    v.get(key).unwrap_or(&EMPTY)
}

/// `True` when the payload should count the player as offline before parsing:
/// empty, not an object, or carrying an "error" key.
pub fn is_unusable(data: &Value) -> bool {
    match data {
        Value::Object(o) => o.is_empty() || o.contains_key("error"),
        _ => true,
    }
}

pub fn parse_player_info(data: &Value, player_name: &str) -> PlayerInfo {
    let global = obj(data, "global");
    let realtime = obj(data, "realtime");
    let legends = obj(data, "legends");

    let name = global
        .get("name")
        .map(py_str)
        .unwrap_or_else(|| player_name.to_string());
    let tag = global
        .get("tag")
        .cloned()
        .unwrap_or(Value::String(String::new()));
    let player_name = if truthy(&tag) {
        format!("{name}#{}", py_str(&tag))
    } else {
        name
    };

    let rank = obj(global, "rank");
    let rank_name = rank
        .get("rankName")
        .map(py_str)
        .unwrap_or_else(|| "Unranked".into());
    let rank_div = rank.get("rankDiv").map(as_int).unwrap_or(0);
    let rank_label = if rank_div > 0 {
        format!("{rank_name} {rank_div}")
    } else {
        rank_name
    };
    let rank_score = rank.get("rankScore").map(as_int).unwrap_or(0);

    let legend = match realtime.get("selectedLegend").filter(|v| truthy(v)) {
        Some(v) => py_str(v),
        None => obj(legends, "selected")
            .get("LegendName")
            .map(py_str)
            .unwrap_or_else(|| "None".into()),
    };

    let is_in_game = realtime.get("isInGame").map(as_int).unwrap_or(0) == 1;
    let is_online = realtime.get("isOnline").map(as_int).unwrap_or(0) == 1;
    let current_state = realtime
        .get("currentState")
        .cloned()
        .unwrap_or(Value::String("offline".into()));

    let status = if is_online {
        // currentState and isInGame update at different times, so check both.
        if current_state == "inMatch" || is_in_game {
            "in_game".to_string()
        } else if truthy(&current_state) {
            py_str(&current_state)
        } else {
            "offline".to_string()
        }
    } else {
        "offline".to_string()
    };

    PlayerInfo {
        player_name,
        rank_label,
        rank_score,
        legend,
        status,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn full_payload_in_match() {
        let data = json!({
            "global": {"name": "Kanav", "tag": "KNV", "rank": {"rankName": "Gold", "rankDiv": 2, "rankScore": 4200}},
            "realtime": {"isOnline": 1, "isInGame": 0, "currentState": "inMatch", "selectedLegend": "Wraith"},
        });
        let p = parse_player_info(&data, "2411561527");
        assert_eq!(p.player_name, "Kanav#KNV");
        assert_eq!(p.rank_label, "Gold 2");
        assert_eq!(p.rank_score, 4200);
        assert_eq!(p.legend, "Wraith");
        assert_eq!(p.status, "in_game");
    }

    #[test]
    fn defaults_when_fields_missing() {
        let p = parse_player_info(&json!({"global": {}}), "123");
        assert_eq!(p.player_name, "123");
        assert_eq!(p.rank_label, "Unranked");
        assert_eq!(p.rank_score, 0);
        assert_eq!(p.legend, "None");
        assert_eq!(p.status, "offline");
    }

    #[test]
    fn legend_falls_back_to_selected_banner() {
        let data = json!({
            "global": {"name": "x", "tag": "", "rank": {"rankName": "Master", "rankDiv": 0, "rankScore": 17000}},
            "realtime": {"isOnline": 1, "isInGame": 1, "currentState": "inLobby", "selectedLegend": ""},
            "legends": {"selected": {"LegendName": "Pathfinder"}},
        });
        let p = parse_player_info(&data, "1");
        assert_eq!(p.player_name, "x");
        assert_eq!(p.rank_label, "Master");
        assert_eq!(p.legend, "Pathfinder");
        // isInGame wins even though currentState says lobby.
        assert_eq!(p.status, "in_game");
    }

    #[test]
    fn online_states_pass_through() {
        let lobby = json!({"realtime": {"isOnline": 1, "currentState": "inLobby"}});
        assert_eq!(parse_player_info(&lobby, "1").status, "inLobby");
        let online = json!({"realtime": {"isOnline": 1, "currentState": "online"}});
        assert_eq!(parse_player_info(&online, "1").status, "online");
        let empty_state = json!({"realtime": {"isOnline": 1, "currentState": ""}});
        assert_eq!(parse_player_info(&empty_state, "1").status, "offline");
        let offline = json!({"realtime": {"isOnline": 0, "currentState": "inMatch"}});
        assert_eq!(parse_player_info(&offline, "1").status, "offline");
    }

    #[test]
    fn unusable_payloads() {
        assert!(is_unusable(&json!({})));
        assert!(is_unusable(&json!({"error": "Player not found"})));
        assert!(is_unusable(&json!([1, 2])));
        assert!(!is_unusable(&json!({"global": {}})));
    }
}
