use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use poise::serenity_prelude as serenity;
use sqlx::PgPool;

use crate::config::Config;
use crate::features;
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
    pub shard_manager: Arc<serenity::ShardManager>,
}

pub async fn run(config: Config, pool: PgPool) -> anyhow::Result<()> {
    let config = Arc::new(config);
    let intents = serenity::GatewayIntents::non_privileged()
        | serenity::GatewayIntents::GUILD_MEMBERS
        | serenity::GatewayIntents::MESSAGE_CONTENT;

    let options = poise::FrameworkOptions {
        commands: {
            let mut commands = features::commands();
            commands.push(help());
            commands
        },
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
                // Without its slash commands synced the bot is still useful, but a
                // failed setup would leave it ignoring every command.
                if let Err(error) = sync_commands(
                    ctx,
                    &framework.options().commands,
                    setup_config.testing_guild_id,
                )
                .await
                {
                    tracing::error!("failed to sync slash commands: {error}");
                }
                Ok(Data {
                    pool,
                    http: reqwest::Client::new(),
                    config: setup_config,
                    start_time: chrono::Local::now(),
                    shard_manager: framework.shard_manager().clone(),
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

/// Replaces the global slash commands with the current ones, then does the same for the
/// servers that have commands of their own. The testing guild's copies are cleared, because
/// they would show up as duplicates.
async fn sync_commands(
    ctx: &serenity::Context,
    commands: &[Command],
    testing_guild_id: Option<u64>,
) -> Result<(), Error> {
    let synced = serenity::Command::set_global_commands(ctx, global_commands(commands)).await?;
    tracing::info!("Synced {} slash commands globally", synced.len());
    let mut guild_ids = features::activity::SERVERS.to_vec();
    guild_ids.extend(testing_guild_id.map(serenity::GuildId::new));
    for guild_id in guild_ids {
        guild_id
            .set_commands(ctx, guild_commands(commands, guild_id))
            .await?;
    }
    Ok(())
}

/// The slash commands that every server has.
pub fn global_commands(commands: &[Command]) -> Vec<serenity::CreateCommand> {
    slash_commands(commands, |c| !features::activity::is_activity_command(c))
}

/// The slash commands that only this server has.
pub fn guild_commands(
    commands: &[Command],
    guild_id: serenity::GuildId,
) -> Vec<serenity::CreateCommand> {
    slash_commands(commands, |c| {
        features::activity::is_activity_command(c) && features::activity::is_enabled(guild_id)
    })
}

fn slash_commands(
    commands: &[Command],
    include: impl Fn(&Command) -> bool,
) -> Vec<serenity::CreateCommand> {
    commands
        .iter()
        .filter(|c| include(c))
        .flat_map(|c| poise::builtins::create_application_commands(std::slice::from_ref(c)))
        .collect()
}

static BACKGROUND_STARTED: AtomicBool = AtomicBool::new(false);

async fn event_handler(
    framework: poise::FrameworkContext<'_, Data, Error>,
    event: &serenity::FullEvent,
) -> Result<(), Error> {
    let ctx = framework.serenity_context;
    let data = framework.user_data;

    // Background loops (reminders, auto-delete channels, ...) start once, on the
    // first Ready. Reconnects fire Ready again; don't start duplicates.
    if let serenity::FullEvent::Ready { .. } = event
        && !BACKGROUND_STARTED.swap(true, Ordering::SeqCst)
    {
        features::start_background_tasks(ctx, data).await;
    }

    features::on_event(ctx, event, data).await;
    Ok(())
}

/// Replies with a short message for failures the user can act on, stays silent
/// for unknown commands and non-owners' prefix commands, and logs everything else.
async fn on_error(error: poise::FrameworkError<'_, Data, Error>) {
    use poise::FrameworkError as E;

    match error {
        // Discord shows a slash command that gets no answer as broken.
        E::NotAnOwner {
            ctx: ctx @ poise::Context::Application(_),
            ..
        } => {
            let text = "Only the bot's owner can use this command.";
            let message = poise::CreateReply::default().content(text).ephemeral(true);
            if let Err(e) = ctx.send(message).await {
                tracing::warn!("could not send error reply: {e}");
            }
        }
        E::UnknownCommand { .. } | E::NotAnOwner { .. } => {}
        E::Setup { error, .. } => tracing::error!("setup failed: {error}"),
        E::EventHandler { error, event, .. } => {
            tracing::error!(
                "event handler error in {}: {error}",
                event.snake_case_name()
            )
        }
        E::GuildOnly { ctx, .. } => {
            reply(
                ctx,
                "This command cannot be used in private messages.".into(),
            )
            .await
        }
        E::CommandCheckFailed { error, ctx, .. } => {
            let text = error
                .map(|e| e.to_string())
                .unwrap_or_else(|| "You do not have permission to use this command.".into());
            reply(ctx, text).await
        }
        E::MissingUserPermissions {
            ctx,
            missing_permissions,
            ..
        } => {
            let text = match missing_permissions {
                Some(perms) => format!(
                    "You are missing {} permission(s) to run this command.",
                    join_names(&perms.get_permission_names())
                ),
                None => "You do not have permission to use this command.".into(),
            };
            reply(ctx, text).await
        }
        E::ArgumentParse {
            error, input, ctx, ..
        } => {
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
            reply(
                ctx,
                "I don't have permissions in this server to do that.".into(),
            )
            .await
        }
        E::Command { error, ctx, .. } => {
            if is_forbidden(error.as_ref()) {
                reply(
                    ctx,
                    "I don't have permissions in this server to do that (probably).".into(),
                )
                .await
            } else if error.is::<ArgsError>() {
                reply(
                    ctx,
                    "Something wrong with the command arguments (probably).".into(),
                )
                .await
            } else {
                tracing::error!(
                    channel = ctx.channel_id().get(),
                    "command `{}` failed: {error}",
                    ctx.command().qualified_name
                );
            }
        }
        other => {
            if let Err(e) = poise::builtins::on_error(other).await {
                tracing::warn!("error while handling error: {e}");
            }
        }
    }
}

/// Shows this message
///
/// `!help` lists the visible commands, `!help <command>` shows one command's usage and description.
#[poise::command(prefix_command, discard_spare_arguments)]
async fn help(ctx: Context<'_>, command: Option<String>) -> Result<(), Error> {
    let commands = &ctx.framework().options().commands;
    let text = match command {
        Some(name) => match find_command(commands, &name) {
            Some(cmd) => command_help(cmd),
            None => format!("No command called \"{name}\" found."),
        },
        None => command_list(commands),
    };
    ctx.say(format!("```\n{text}\n```")).await?;
    Ok(())
}

fn find_command<'a>(commands: &'a [Command], name: &str) -> Option<&'a Command> {
    commands
        .iter()
        .find(|c| !c.hide_in_help && (c.name == name || c.aliases.iter().any(|a| a == name)))
}

fn command_list(commands: &[Command]) -> String {
    let mut visible: Vec<&Command> = commands
        .iter()
        .filter(|c| !c.hide_in_help && c.prefix_action.is_some())
        .collect();
    visible.sort_by(|a, b| a.name.cmp(&b.name));
    let width = visible.iter().map(|c| c.name.len()).max().unwrap_or(0);
    let mut out = String::from("Commands:\n");
    for c in visible {
        let desc = c.description.as_deref().unwrap_or("");
        out.push_str(&format!("  {:<width$} {desc}\n", c.name));
    }
    out.push_str("\nType !help command for more info on a command.");
    out
}

fn command_help(cmd: &Command) -> String {
    let params: Vec<String> = cmd
        .parameters
        .iter()
        .map(|p| {
            if p.required {
                format!("<{}>", p.name)
            } else {
                format!("[{}]", p.name)
            }
        })
        .collect();
    let mut out = format!("!{} {}", cmd.name, params.join(" "))
        .trim_end()
        .to_string();
    if !cmd.aliases.is_empty() {
        out.push_str(&format!("\nAliases: {}", cmd.aliases.join(", ")));
    }
    if let Some(desc) = cmd.help_text.as_deref().or(cmd.description.as_deref()) {
        out.push_str(&format!("\n\n{desc}"));
    }
    let subs: Vec<&str> = cmd.subcommands.iter().map(|s| &*s.name).collect();
    if !subs.is_empty() {
        out.push_str(&format!("\n\nSubcommands: {}", subs.join(", ")));
    }
    out
}

/// Join names into a sentence: "A", "A and B", "A, B, and C".
fn join_names(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [one] => (*one).to_string(),
        [a, b] => format!("{a} and {b}"),
        [rest @ .., last] => format!("{}, and {last}", rest.join(", ")),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stats_is_registered_only_where_activity_is_recorded() {
        let commands = features::commands();
        let names = |builders: Vec<serenity::CreateCommand>| -> Vec<String> {
            let name = |b| {
                serde_json::to_value(b).unwrap()["name"]
                    .as_str()
                    .unwrap()
                    .into()
            };
            builders.into_iter().map(name).collect()
        };
        let global = names(global_commands(&commands));
        assert!(global.contains(&"tag".into()) && !global.contains(&"stats".into()));
        let enabled = features::activity::SERVERS[0];
        assert_eq!(names(guild_commands(&commands, enabled)), ["stats"]);
        let other = serenity::GuildId::new(1);
        assert!(names(guild_commands(&commands, other)).is_empty());
    }

    #[test]
    fn joins_permission_names() {
        assert_eq!(join_names(&["Manage Channels"]), "Manage Channels");
        assert_eq!(join_names(&["A", "B"]), "A and B");
        assert_eq!(join_names(&["A", "B", "C"]), "A, B, and C");
    }
}
