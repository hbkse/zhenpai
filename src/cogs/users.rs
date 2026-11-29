//! Users: map Discord IDs to usernames and Steam IDs. Port of cogs/users.
//!
//! The startup users.json loader (load_users.py) is intentionally not ported.

use poise::serenity_prelude as serenity;
use serde_json::Value;

use crate::bot::{Command, Context, Data, Error};

pub fn commands() -> Vec<Command> {
    vec![adduser(), userinfo(), listusers(), loadusers()]
}

pub async fn on_event(
    _ctx: &serenity::Context,
    _event: &serenity::FullEvent,
    _data: &Data,
) -> Result<(), Error> {
    Ok(())
}

pub async fn start(_ctx: &serenity::Context, _data: &Data) {}

// discord.Color presets used by the Python embeds.
const BLUE: u32 = 0x3498db;
const GREEN: u32 = 0x2ecc71;
const ORANGE: u32 = 0xe67e22;

fn steam_suffix(steamid64: Option<i64>) -> String {
    match steamid64 {
        Some(id) if id != 0 => format!(" with Steam ID: {id}"),
        _ => String::new(),
    }
}

/// Add a new user to the system
///
/// Usage: !adduser <discord_id> <discord_username> [steamid64]
/// Example: !adduser 123456789 "username" 76561198012345678
#[poise::command(discard_spare_arguments, prefix_command)]
async fn adduser(
    ctx: Context<'_>,
    discord_id: i64,
    discord_username: String,
    steamid64: Option<i64>,
) -> Result<(), Error> {
    let pool = &ctx.data().pool;
    let result: Result<bool, sqlx::Error> = async {
        let existed = db::get_user_by_discord_id(pool, discord_id)
            .await?
            .is_some();
        db::create_user(pool, discord_id, &discord_username, steamid64).await?;
        Ok(existed)
    }
    .await;

    match result {
        Ok(existed) => {
            let verb = if existed {
                "Updated user"
            } else {
                "Added new user"
            };
            ctx.say(format!(
                "✅ {verb} **{discord_username}** (ID: {discord_id}){}",
                steam_suffix(steamid64)
            ))
            .await?;
        }
        Err(e) => {
            tracing::error!("Error adding user: {e}");
            ctx.say(format!("❌ Error adding user: {e}")).await?;
        }
    }
    Ok(())
}

/// Get information about a user
///
/// Usage: !userinfo <discord_id>
#[poise::command(discard_spare_arguments, prefix_command)]
async fn userinfo(ctx: Context<'_>, discord_id: i64) -> Result<(), Error> {
    match db::get_user_by_discord_id(&ctx.data().pool, discord_id).await {
        Ok(Some(user)) => {
            let embed = serenity::CreateEmbed::new()
                .title("User Information")
                .color(BLUE)
                .field("Discord ID", user.discord_id.to_string(), true)
                .field("Username", user.discord_username, true)
                .field(
                    "Steam ID",
                    user.steamid64
                        .filter(|&s| s != 0)
                        .map(|s| s.to_string())
                        .unwrap_or_else(|| "Not set".into()),
                    true,
                );
            ctx.send(poise::CreateReply::default().embed(embed)).await?;
        }
        Ok(None) => {
            ctx.say(format!("❌ User with Discord ID {discord_id} not found"))
                .await?;
        }
        Err(e) => {
            tracing::error!("Error getting user info: {e}");
            ctx.say(format!("❌ Error getting user info: {e}")).await?;
        }
    }
    Ok(())
}

/// List all users in the system
#[poise::command(discard_spare_arguments, prefix_command)]
async fn listusers(ctx: Context<'_>) -> Result<(), Error> {
    let result: Result<(), Error> = async {
        let users = db::get_all_users(&ctx.data().pool).await?;
        if users.is_empty() {
            ctx.say("No users found in the system").await?;
            return Ok(());
        }
        // Like the Python bot, one field per user. Discord caps embeds at 25
        // fields, so with more users this fails and the error is reported.
        let mut embed = serenity::CreateEmbed::new().title("All Users").color(GREEN);
        for user in users {
            let steam_info = match user.steamid64 {
                Some(s) if s != 0 => format!("Steam: {s}"),
                _ => "No Steam ID".into(),
            };
            embed = embed.field(
                format!("{} (ID: {})", user.discord_username, user.discord_id),
                steam_info,
                false,
            );
        }
        ctx.send(poise::CreateReply::default().embed(embed)).await?;
        Ok(())
    }
    .await;

    if let Err(e) = result {
        tracing::error!("Error listing users: {e}");
        ctx.say(format!("❌ Error listing users: {e}")).await?;
    }
    Ok(())
}

/// Load users from a .txt or .json file attachment
///
/// Usage: Reply to a message with a .txt or .json file attachment containing JSON user data with !loadusers
/// The JSON should be an array of user objects with 'id', 'steamId', and 'handle' fields
#[poise::command(discard_spare_arguments, prefix_command)]
async fn loadusers(ctx: Context<'_>) -> Result<(), Error> {
    if let Err(e) = loadusers_inner(ctx).await {
        tracing::error!("Error in loadusers command: {e}");
        ctx.say(format!("❌ Error loading users: {e}")).await?;
    }
    Ok(())
}

async fn loadusers_inner(ctx: Context<'_>) -> Result<(), Error> {
    let reference = match ctx {
        poise::Context::Prefix(p) => p.msg.message_reference.clone(),
        poise::Context::Application(_) => None,
    };
    let Some(message_id) = reference.and_then(|r| r.message_id) else {
        ctx.say("❌ Please reply to a message with a .txt or .json file attachment containing JSON user data with this command.").await?;
        return Ok(());
    };

    let referenced = ctx.channel_id().message(ctx, message_id).await?;
    let Some(attachment) = referenced.attachments.iter().find(|a| {
        let name = a.filename.to_lowercase();
        name.ends_with(".txt") || name.ends_with(".json")
    }) else {
        ctx.say("❌ The referenced message must have a .txt or .json file attachment.")
            .await?;
        return Ok(());
    };

    let text = match attachment.download().await {
        Ok(bytes) => match String::from_utf8(bytes) {
            Ok(text) => text,
            Err(e) => {
                ctx.say(format!("❌ Error reading file: {e}")).await?;
                return Ok(());
            }
        },
        Err(e) => {
            ctx.say(format!("❌ Error reading file: {e}")).await?;
            return Ok(());
        }
    };

    let users_data: Value = match serde_json::from_str(&text) {
        Ok(v) => v,
        Err(e) => {
            ctx.say(format!("❌ Invalid JSON format in file: {e}"))
                .await?;
            return Ok(());
        }
    };
    let Value::Array(users_data) = users_data else {
        ctx.say("❌ JSON should be an array of user objects.")
            .await?;
        return Ok(());
    };

    let (processed, updated, errors) = process_users_data(&ctx.data().pool, &users_data).await;

    let mut embed = serenity::CreateEmbed::new()
        .title("User Import Results")
        .color(GREEN)
        .field("New Users Added", processed.to_string(), true)
        .field("Users Updated", updated.to_string(), true)
        .field("Total Processed", (processed + updated).to_string(), true);
    if !errors.is_empty() {
        embed =
            embed
                .color(ORANGE)
                .field("Errors", format!("```{}```", error_summary(&errors)), false);
    }
    ctx.send(poise::CreateReply::default().embed(embed)).await?;

    tracing::info!(
        "User import completed by {}: {processed} new, {updated} updated, {} errors",
        ctx.author().tag(),
        errors.len()
    );
    Ok(())
}

/// First 5 errors, plus a count of the rest.
fn error_summary(errors: &[String]) -> String {
    let mut text = errors
        .iter()
        .take(5)
        .cloned()
        .collect::<Vec<_>>()
        .join("\n");
    if errors.len() > 5 {
        text.push_str(&format!("\n... and {} more errors", errors.len() - 5));
    }
    text
}

#[derive(Debug, PartialEq)]
struct ParsedUser {
    discord_id: i64,
    handle: String,
    steamid64: Option<i64>,
}

/// Python's `int(x)` for JSON values: ints, integral floats and numeric strings.
fn py_int(v: &Value) -> Result<i64, String> {
    match v {
        Value::Number(n) => n
            .as_i64()
            .or_else(|| {
                n.as_f64()
                    .filter(|f| f.is_finite())
                    .map(|f| f.trunc() as i64)
            })
            .ok_or_else(|| format!("invalid literal for int(): {n}")),
        Value::String(s) => s
            .trim()
            .parse::<i64>()
            .map_err(|_| format!("invalid literal for int() with base 10: '{s}'")),
        Value::Bool(b) => Ok(*b as i64),
        Value::Null => Err("int() argument must be a string or a number, not 'NoneType'".into()),
        other => Err(format!(
            "int() argument must be a string or a number, not {other}"
        )),
    }
}

/// Python truthiness for the optional fields.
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

/// Validate one entry the way user_utils.process_users_data did.
fn parse_user(entry: &Value) -> Result<ParsedUser, String> {
    let Value::Object(obj) = entry else {
        return Err(format!("Error processing user {entry}: not an object"));
    };
    let discord_id = py_int(obj.get("id").unwrap_or(&Value::Null))
        .map_err(|e| format!("Invalid data for user: {entry} - {e}"))?;
    let handle = obj.get("handle").filter(|h| truthy(h));
    if discord_id == 0 || handle.is_none() {
        return Err(format!("Missing required fields for user: {entry}"));
    }
    let handle = match handle.unwrap() {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    let steamid64 = match obj.get("steamId") {
        Some(v) if truthy(v) => {
            Some(py_int(v).map_err(|e| format!("Invalid data for user: {entry} - {e}"))?)
        }
        _ => None,
    };
    Ok(ParsedUser {
        discord_id,
        handle,
        steamid64,
    })
}

/// Returns (new users, updated users, errors).
async fn process_users_data(pool: &sqlx::PgPool, users: &[Value]) -> (u32, u32, Vec<String>) {
    let (mut processed, mut updated, mut errors) = (0, 0, Vec::new());
    for entry in users {
        let user = match parse_user(entry) {
            Ok(u) => u,
            Err(e) => {
                tracing::warn!("{e}");
                errors.push(e);
                continue;
            }
        };
        let res: Result<bool, sqlx::Error> = async {
            let existed = db::get_user_by_discord_id(pool, user.discord_id)
                .await?
                .is_some();
            db::create_user(pool, user.discord_id, &user.handle, user.steamid64).await?;
            Ok(existed)
        }
        .await;
        match res {
            Ok(true) => {
                updated += 1;
                tracing::info!("Updated user: {} (ID: {})", user.handle, user.discord_id);
            }
            Ok(false) => {
                processed += 1;
                tracing::info!(
                    "Created new user: {} (ID: {})",
                    user.handle,
                    user.discord_id
                );
            }
            Err(e) => {
                let msg = format!("Error processing user {entry}: {e}");
                tracing::error!("{msg}");
                errors.push(msg);
            }
        }
    }
    (processed, updated, errors)
}

// ---------------------------------------------------------------------------
// Database (port of cogs/users/db.py; only the queries the commands use)
// ---------------------------------------------------------------------------

pub(crate) mod db {
    use sqlx::PgPool;

    #[derive(Debug, Clone, PartialEq)]
    pub struct UserRecord {
        pub discord_id: i64,
        pub discord_username: String,
        pub steamid64: Option<i64>,
    }

    pub async fn get_user_by_discord_id(
        pool: &PgPool,
        discord_id: i64,
    ) -> sqlx::Result<Option<UserRecord>> {
        sqlx::query_as!(
            UserRecord,
            "SELECT discord_id, discord_username, steamid64 FROM users WHERE discord_id = $1",
            discord_id
        )
        .fetch_optional(pool)
        .await
    }

    pub async fn get_all_users(pool: &PgPool) -> sqlx::Result<Vec<UserRecord>> {
        sqlx::query_as!(
            UserRecord,
            "SELECT discord_id, discord_username, steamid64 FROM users ORDER BY discord_id"
        )
        .fetch_all(pool)
        .await
    }

    /// Insert, or update username and Steam ID if the user exists.
    pub async fn create_user(
        pool: &PgPool,
        discord_id: i64,
        discord_username: &str,
        steamid64: Option<i64>,
    ) -> sqlx::Result<UserRecord> {
        sqlx::query_as!(
            UserRecord,
            r#"INSERT INTO users (discord_id, discord_username, steamid64)
               VALUES ($1, $2, $3)
               ON CONFLICT (discord_id) DO UPDATE SET
                   discord_username = EXCLUDED.discord_username,
                   steamid64 = EXCLUDED.steamid64
               RETURNING discord_id, discord_username, steamid64"#,
            discord_id,
            discord_username,
            steamid64
        )
        .fetch_one(pool)
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use sqlx::PgPool;

    #[test]
    fn parse_user_variants() {
        assert_eq!(
            parse_user(&json!({"id": "123", "handle": "bob", "steamId": "765"})).unwrap(),
            ParsedUser {
                discord_id: 123,
                handle: "bob".into(),
                steamid64: Some(765)
            }
        );
        assert_eq!(
            parse_user(&json!({"id": 5, "handle": "x", "steamId": null}))
                .unwrap()
                .steamid64,
            None
        );
        assert_eq!(
            parse_user(&json!({"id": 5, "handle": "x", "steamId": ""}))
                .unwrap()
                .steamid64,
            None
        );
        assert!(
            parse_user(&json!({"id": 5}))
                .unwrap_err()
                .starts_with("Missing required fields")
        );
        assert!(
            parse_user(&json!({"id": 0, "handle": "x"}))
                .unwrap_err()
                .starts_with("Missing required fields")
        );
        assert!(
            parse_user(&json!({"id": "abc", "handle": "x"}))
                .unwrap_err()
                .starts_with("Invalid data")
        );
        assert!(
            parse_user(&json!({"handle": "x"}))
                .unwrap_err()
                .starts_with("Invalid data")
        );
        assert!(
            parse_user(&json!("nope"))
                .unwrap_err()
                .starts_with("Error processing user")
        );
    }

    #[test]
    fn error_summary_truncates() {
        let errs: Vec<String> = (0..7).map(|i| format!("e{i}")).collect();
        assert_eq!(error_summary(&errs[..2]), "e0\ne1");
        assert_eq!(
            error_summary(&errs),
            "e0\ne1\ne2\ne3\ne4\n... and 2 more errors"
        );
    }

    #[test]
    fn steam_suffix_formatting() {
        assert_eq!(steam_suffix(Some(42)), " with Steam ID: 42");
        assert_eq!(steam_suffix(None), "");
    }

    #[sqlx::test]
    async fn db_upsert(pool: PgPool) -> sqlx::Result<()> {
        assert!(db::get_user_by_discord_id(&pool, 1).await?.is_none());
        db::create_user(&pool, 2, "b", None).await?;
        db::create_user(&pool, 1, "a", Some(10)).await?;
        let u = db::create_user(&pool, 1, "a2", None).await?;
        assert_eq!(
            u,
            db::UserRecord {
                discord_id: 1,
                discord_username: "a2".into(),
                steamid64: None
            }
        );

        let all = db::get_all_users(&pool).await?;
        assert_eq!(
            all.iter().map(|u| u.discord_id).collect::<Vec<_>>(),
            vec![1, 2]
        );
        Ok(())
    }

    #[sqlx::test]
    async fn import_counts_new_and_updated(pool: PgPool) -> sqlx::Result<()> {
        db::create_user(&pool, 1, "old", None).await?;
        let data = vec![
            json!({"id": "1", "handle": "renamed", "steamId": "99"}),
            json!({"id": 2, "handle": "new"}),
            json!({"id": 3}),
        ];
        let (new, updated, errors) = process_users_data(&pool, &data).await;
        assert_eq!((new, updated, errors.len()), (1, 1, 1));
        let u = db::get_user_by_discord_id(&pool, 1).await?.unwrap();
        assert_eq!(
            (u.discord_username.as_str(), u.steamid64),
            ("renamed", Some(99))
        );
        Ok(())
    }
}
