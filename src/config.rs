use anyhow::{Context as _, Result};

/// Runtime configuration, read from environment variables.
#[derive(Debug, Clone)]
pub struct Config {
    pub discord_bot_token: String,
    pub owner_id: u64,
    /// Startup syncs slash commands globally and clears this guild's own copies.
    /// `!sync 0 true` copies them to a guild until the next start.
    pub testing_guild_id: Option<u64>,
    pub apex_api_key: Option<String>,
    /// Signs `/ask` in to the owner's Claude plan. Made with `claude setup-token`.
    pub claude_token: Option<String>,
    /// Where copies of tagged files are kept. Without it, tags only store links.
    pub tag_bucket: Option<TagBucket>,
    pub commit_hash: String,
    pub port: u16,
}

/// An S3-compatible bucket.
#[derive(Debug, Clone)]
pub struct TagBucket {
    pub name: String,
    pub endpoint: String,
    pub region: String,
    pub access_key_id: String,
    pub secret_key: String,
}

impl TagBucket {
    fn from_env() -> Result<Option<Self>> {
        let Some(name) = optional("TAG_BUCKET") else {
            return Ok(None);
        };
        Ok(Some(Self {
            name,
            endpoint: required("TAG_BUCKET_ENDPOINT")?,
            region: required("TAG_BUCKET_REGION")?,
            access_key_id: required("TAG_BUCKET_ACCESS_KEY_ID")?,
            secret_key: required("TAG_BUCKET_SECRET_KEY")?,
        }))
    }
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
            // Terminals wrap the token, so a copied one can have line breaks in it.
            claude_token: optional("CLAUDE_CODE_OAUTH_TOKEN")
                .map(|t| t.split_whitespace().collect()),
            tag_bucket: TagBucket::from_env()?,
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
