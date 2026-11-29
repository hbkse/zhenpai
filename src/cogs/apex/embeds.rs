//! Port of cogs/apex/apex_embed_builder.py.

use poise::serenity_prelude::{CreateEmbed, CreateEmbedFooter, Timestamp};

use super::players::PlayerInfo;

const PROGRESS_BAR_WIDTH: usize = 20;

/// RP required for each rank in ascending order. The last entry (16000) is Master.
const RP_THRESHOLDS_ASC: [i64; 25] = [
    0, 250, 500, 750, 1000, 1500, 2000, 2500, 3000, 3500, 4000, 4500, 5250, 6000, 6750, 7500, 8250,
    9000, 10000, 11000, 12000, 13000, 14000, 15000, 16000,
];
const APEX_PREDATOR_NOTE: &str = "Top 750 only";

/// Real progress based on processed players, with nicer visuals.
pub fn progress_embed(processed: usize, total: usize) -> CreateEmbed {
    let total = total.max(1);
    let pct = (processed as f64 / total as f64).clamp(0.0, 1.0);
    CreateEmbed::new()
        .title("Lobbies?")
        .description(progress_text(processed, total, pct))
        .color(progress_color(pct))
        .timestamp(Timestamp::now())
        .footer(CreateEmbedFooter::new("!playing"))
}

/// A loading bar with progression.
pub fn progress_text(processed: usize, total: usize, pct: f64) -> String {
    // Python's round() rounds half to even.
    let filled = (pct * PROGRESS_BAR_WIDTH as f64).round_ties_even() as usize;
    let empty = PROGRESS_BAR_WIDTH - filled;
    let bar = format!("{}{}", "▰".repeat(filled), "▱".repeat(empty));
    let percent = format!("{:>3}%", (pct * 100.0) as i64);
    format!("Fetching player data...\n```[{bar}]  {percent}  ({processed}/{total})```")
}

/// Smooth gradient from red -> yellow -> green as progress increases
/// (HSV hue from 0.0 = red to 0.33 = green).
pub fn progress_color(pct: f64) -> u32 {
    let (r, g, b) = hsv_to_rgb(0.33 * pct, 0.85, 1.0);
    let (r, g, b) = ((r * 255.0) as u32, (g * 255.0) as u32, (b * 255.0) as u32);
    (r << 16) | (g << 8) | b
}

/// Python's colorsys.hsv_to_rgb.
fn hsv_to_rgb(h: f64, s: f64, v: f64) -> (f64, f64, f64) {
    if s == 0.0 {
        return (v, v, v);
    }
    let i = (h * 6.0).trunc();
    let f = h * 6.0 - i;
    let p = v * (1.0 - s);
    let q = v * (1.0 - s * f);
    let t = v * (1.0 - s * (1.0 - f));
    match (i as i64).rem_euclid(6) {
        0 => (v, t, p),
        1 => (q, v, p),
        2 => (p, v, t),
        3 => (p, q, v),
        4 => (t, p, v),
        _ => (v, p, q),
    }
}

/// RP needed to reach the next rank threshold. `None` at or above Master
/// (the next rank is Predator, top-750 only).
pub fn rp_to_next_rank(rank_score: i64) -> Option<i64> {
    RP_THRESHOLDS_ASC
        .iter()
        .find(|&&t| rank_score < t)
        .map(|t| t - rank_score)
}

/// Human-friendly text for progress toward the next rank.
pub fn format_rank_progress(rank_score: i64) -> String {
    match rp_to_next_rank(rank_score) {
        None => APEX_PREDATOR_NOTE.to_string(),
        Some(rp) => format!("{rp} RP to next rank"),
    }
}

pub fn playing_embed(in_game: &[PlayerInfo], online: &[PlayerInfo]) -> CreateEmbed {
    let active = in_game.len() + online.len();
    let mut embed = CreateEmbed::new().title("Lobbies?");

    if active == 0 {
        embed = embed.description("nobody's on").color(0x777777);
    } else {
        embed = embed.color(if in_game.is_empty() {
            0x43B581
        } else {
            0x00A3FF
        });
        if !in_game.is_empty() {
            embed = embed.field(
                format!("In Game ({})", in_game.len()),
                field_value(in_game),
                false,
            );
        }
        if !online.is_empty() {
            embed = embed.field(
                format!("🛋️ In Lobby ({})", online.len()),
                field_value(online),
                false,
            );
        }
    }

    embed
        .timestamp(Timestamp::now())
        .footer(CreateEmbedFooter::new(format!("Active players: {active}")))
}

/// One line per player, truncated to Discord's 1024-character field limit.
pub fn field_value(players: &[PlayerInfo]) -> String {
    let joined = players
        .iter()
        .map(player_line)
        .collect::<Vec<_>>()
        .join("\n");
    let truncated: String = joined.chars().take(1024).collect();
    if truncated.is_empty() {
        "—".to_string()
    } else {
        truncated
    }
}

pub fn player_line(p: &PlayerInfo) -> String {
    format!(
        "• **{}** — {} • {} ({})",
        p.player_name,
        p.legend,
        p.rank_label,
        format_rank_progress(p.rank_score)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hsv_matches_colorsys() {
        // colorsys.hsv_to_rgb(0.0, 0.85, 1.0) == (1.0, 0.15, 0.15) -> (255, 38, 38)
        assert_eq!(progress_color(0.0), (255 << 16) | (38 << 8) | 38);
        // Values computed with Python's colorsys for the same inputs.
        assert_eq!(progress_color(1.0), 0x2AFF26);
        assert_eq!(progress_color(5.0 / 17.0), 0xFFA426);
        assert_eq!(hsv_to_rgb(0.5, 0.0, 0.7), (0.7, 0.7, 0.7));
    }

    #[test]
    fn progress_bar() {
        assert_eq!(
            progress_text(0, 17, 0.0),
            "Fetching player data...\n```[▱▱▱▱▱▱▱▱▱▱▱▱▱▱▱▱▱▱▱▱]    0%  (0/17)```"
        );
        // 5/17*20 = 5.88 -> 6 filled; int(29.41) = 29
        assert_eq!(
            progress_text(5, 17, 5.0 / 17.0),
            "Fetching player data...\n```[▰▰▰▰▰▰▱▱▱▱▱▱▱▱▱▱▱▱▱▱]   29%  (5/17)```"
        );
        assert!(progress_text(17, 17, 1.0).contains("[▰▰▰▰▰▰▰▰▰▰▰▰▰▰▰▰▰▰▰▰]  100%  (17/17)"));
        // Round half to even, like Python: 0.125 * 20 = 2.5 -> 2 filled.
        assert!(progress_text(1, 8, 0.125).contains("[▰▰▱"));
    }

    #[test]
    fn rank_progress() {
        assert_eq!(format_rank_progress(0), "250 RP to next rank");
        assert_eq!(format_rank_progress(4999), "251 RP to next rank");
        assert_eq!(format_rank_progress(15999), "1 RP to next rank");
        assert_eq!(format_rank_progress(16000), "Top 750 only");
        assert_eq!(format_rank_progress(-5), "5 RP to next rank");
    }

    #[test]
    fn lines_and_truncation() {
        let p = PlayerInfo {
            player_name: "Kanav#tag".into(),
            rank_label: "Gold 2".into(),
            rank_score: 4000,
            legend: "Wraith".into(),
            status: "in_game".into(),
        };
        assert_eq!(
            player_line(&p),
            "• **Kanav#tag** — Wraith • Gold 2 (500 RP to next rank)"
        );
        let many = vec![p; 40];
        assert_eq!(field_value(&many).chars().count(), 1024);
        assert_eq!(field_value(&[]), "—");
    }
}
