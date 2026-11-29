use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use poise::serenity_prelude as serenity;
use sqlx::PgPool;

use crate::cogs;
use crate::config::Config;
use crate::util::ArgsError;

pub type Error = Box<dyn std::error::Error + Send + Sync>;
pub type Context<'a> = poise::Context<'a, Data, Error>;
pub type Command = poise::Command<Data, Error>;

/// Shared state handed to every command and event handler. Cheap to clone,
/// so background tasks can take their own copy.
#[derive(Clone)]
pub struct Data {
    pub pool: PgPool,
    pub http: reqwest::Client,
    pub config: Arc<Config>,
    pub start_time: chrono::DateTime<chrono::Local>,
}

pub async fn run(config: Config, pool: PgPool) -> anyhow::Result<()> {
    let config = Arc::new(config);
    let intents = serenity::GatewayIntents::non_privileged()
        | serenity::GatewayIntents::GUILD_MEMBERS
        | serenity::GatewayIntents::MESSAGE_CONTENT;

    let options = poise::FrameworkOptions {
        commands: cogs::commands(),
        prefix_options: poise::PrefixFrameworkOptions {
            prefix: Some("!".into()),
            mention_as_prefix: false,
            ..Default::default()
        },
        owners: [serenity::UserId::new(config.owner_id)].into(),
        initialize_owners: false,
        on_error: |error| Box::pin(on_error(error)),
        event_handler: |framework, event| Box::pin(event_handler(framework, event)),
        ..Default::default()
    };

    let setup_config = config.clone();
    let framework = poise::Framework::builder()
        .options(options)
        .setup(move |ctx, ready, framework| {
            Box::pin(async move {
                tracing::info!("Logged in as: {}", ready.user.name);
                tracing::info!("Commit hash: {}", setup_config.commit_hash);
                if let Some(guild_id) = setup_config.testing_guild_id {
                    tracing::info!("Syncing commands to {guild_id}");
                    poise::builtins::register_in_guild(
                        ctx,
                        &framework.options().commands,
                        serenity::GuildId::new(guild_id),
                    )
                    .await?;
                    tracing::info!("Finished syncing commands");
                }
                Ok(Data {
                    pool,
                    http: reqwest::Client::new(),
                    config: setup_config,
                    start_time: chrono::Local::now(),
                })
            })
        })
        .build();

    let mut client = serenity::ClientBuilder::new(&config.discord_bot_token, intents)
        .framework(framework)
        .await?;
    client.start().await?;
    Ok(())
}

static BACKGROUND_STARTED: AtomicBool = AtomicBool::new(false);

async fn event_handler(
    framework: poise::FrameworkContext<'_, Data, Error>,
    event: &serenity::FullEvent,
) -> Result<(), Error> {
    let ctx = framework.serenity_context;
    let data = framework.user_data;

    // Background loops (reminders, draft scheduling, ...) start once, on the
    // first Ready. Reconnects fire Ready again; don't start duplicates.
    if let serenity::FullEvent::Ready { .. } = event {
        if !BACKGROUND_STARTED.swap(true, Ordering::SeqCst) {
            cogs::start_background_tasks(ctx, data).await;
        }
    }

    cogs::on_event(ctx, event, data).await;
    Ok(())
}

/// Mirrors the Python bot's on_command_error: the same user-facing messages
/// for the same failures, silence for unknown commands and non-owners, and a
/// log line for everything else.
async fn on_error(error: poise::FrameworkError<'_, Data, Error>) {
    use poise::FrameworkError as E;

    match error {
        E::UnknownCommand { .. } | E::NotAnOwner { .. } => {}
        E::Setup { error, .. } => tracing::error!("setup failed: {error}"),
        E::EventHandler { error, event, .. } => {
            tracing::warn!("event handler error in {}: {error}", event.snake_case_name())
        }
        E::GuildOnly { ctx, .. } => {
            reply(ctx, "This command cannot be used in private messages.".into()).await
        }
        E::CommandCheckFailed { error, ctx, .. } => {
            let text = error
                .map(|e| e.to_string())
                .unwrap_or_else(|| "You do not have permission to use this command.".into());
            reply(ctx, text).await
        }
        E::MissingUserPermissions { ctx, .. } => {
            reply(ctx, "You do not have permission to use this command.".into()).await
        }
        E::ArgumentParse { error, input, ctx, .. } => {
            let text = if error.is::<poise::TooManyArguments>() {
                "Too many argument(s)."
            } else if input.is_none() {
                "Missing argument(s)."
            } else {
                "Invalid argument(s)."
            };
            reply(ctx, text.into()).await
        }
        E::MissingBotPermissions { ctx, .. } => {
            reply(ctx, "I don't have permissions in this server to do that.".into()).await
        }
        E::Command { error, ctx, .. } => {
            if is_forbidden(error.as_ref()) {
                reply(ctx, "I don't have permissions in this server to do that (probably).".into())
                    .await
            } else if error.is::<ArgsError>() {
                reply(ctx, "Something wrong with the command arguments (probably).".into()).await
            } else {
                tracing::warn!("command `{}` failed: {error}", ctx.command().qualified_name);
            }
        }
        other => {
            if let Err(e) = poise::builtins::on_error(other).await {
                tracing::warn!("error while handling error: {e}");
            }
        }
    }
}

async fn reply(ctx: Context<'_>, text: String) {
    if let Err(e) = ctx.say(text).await {
        tracing::warn!("could not send error reply: {e}");
    }
}

fn is_forbidden(error: &(dyn std::error::Error + Send + Sync + 'static)) -> bool {
    use serenity::{Error as SError, HttpError};
    match error.downcast_ref::<SError>() {
        Some(SError::Http(HttpError::UnsuccessfulRequest(resp))) => {
            resp.status_code == serenity::StatusCode::FORBIDDEN
        }
        _ => false,
    }
}
