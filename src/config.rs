use anyhow::{Context as _, Result};

/// Runtime configuration, read from the same environment variable names the
/// Python bot used.
#[derive(Debug, Clone)]
pub struct Config {
    pub discord_bot_token: String,
    pub owner_id: u64,
    /// Slash commands are registered to this guild on startup (like the Python
    /// bot). Global registration is manual via `!sync global`.
    pub testing_guild_id: Option<u64>,
    pub apex_api_key: Option<String>,
    pub tft_tools_base_url: Option<String>,
    pub commit_hash: String,
    pub port: u16,
}

impl Config {
    pub fn from_env() -> Result<Self> {
        Ok(Self {
            discord_bot_token: required("DISCORD_BOT_TOKEN")?,
            owner_id: required("OWNER_ID")?
                .parse()
                .context("OWNER_ID must be an integer")?,
            testing_guild_id: optional("TESTING_GUILD_ID")
                .map(|v| v.parse())
                .transpose()
                .context("TESTING_GUILD_ID must be an integer")?,
            apex_api_key: optional("APEX_API_KEY"),
            tft_tools_base_url: optional("TFT_TOOLS_BASE_URL"),
            commit_hash: optional("COMMIT_HASH")
                .or_else(|| optional("RAILWAY_GIT_COMMIT_SHA"))
                .unwrap_or_else(|| "local".into()),
            port: optional("PORT")
                .map(|p| p.parse())
                .transpose()
                .context("PORT must be a port number")?
                .unwrap_or(5757),
        })
    }
}

/// DATABASE_URL, or one assembled from the PG* variables.
pub fn database_url() -> Result<String> {
    if let Some(url) = optional("DATABASE_URL") {
        return Ok(url);
    }
    Ok(format!(
        "postgres://{}:{}@{}:{}/{}",
        required("PGUSER")?,
        required("PGPASSWORD")?,
        required("PGHOST")?,
        optional("PGPORT").unwrap_or_else(|| "5432".into()),
        required("PGDATABASE")?,
    ))
}

fn optional(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

fn required(name: &str) -> Result<String> {
    optional(name).with_context(|| format!("missing required environment variable {name}"))
}
