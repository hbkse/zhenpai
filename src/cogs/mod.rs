//! One module per Python cog. Every module exposes the same three hooks:
//!
//! - `commands()`  the module's poise commands
//! - `on_event()`  called for every gateway event (messages, voice state, ...)
//! - `start()`     called once after the first Ready, to spawn background loops
//!
//! Modules keep any in-memory state in their own statics; nothing here needs
//! to change when a module's internals do.

use poise::serenity_prelude as serenity;

use crate::bot::{Command, Data};

pub mod admin;
pub mod apex;
pub mod draft_scheduling;
pub mod misc;
pub mod remindme;
pub mod reposts;
pub mod riot;
pub mod saturday;
pub mod tags;
pub mod ten_minute_channel;
pub mod users;
pub mod voice_logging;
pub mod wow;

pub fn commands() -> Vec<Command> {
    let mut all = Vec::new();
    all.extend(admin::commands());
    all.extend(apex::commands());
    all.extend(draft_scheduling::commands());
    all.extend(misc::commands());
    all.extend(remindme::commands());
    all.extend(reposts::commands());
    all.extend(riot::commands());
    all.extend(saturday::commands());
    all.extend(tags::commands());
    all.extend(ten_minute_channel::commands());
    all.extend(users::commands());
    all.extend(voice_logging::commands());
    all.extend(wow::commands());
    all
}

pub async fn on_event(ctx: &serenity::Context, event: &serenity::FullEvent, data: &Data) {
    macro_rules! dispatch {
        ($($m:ident),*) => {$(
            if let Err(e) = $m::on_event(ctx, event, data).await {
                tracing::warn!("{} failed handling {}: {e}", stringify!($m), event.snake_case_name());
            }
        )*};
    }
    dispatch!(
        admin,
        apex,
        draft_scheduling,
        misc,
        remindme,
        reposts,
        riot,
        saturday,
        tags,
        ten_minute_channel,
        users,
        voice_logging,
        wow
    );
}

pub async fn start_background_tasks(ctx: &serenity::Context, data: &Data) {
    admin::start(ctx, data).await;
    apex::start(ctx, data).await;
    draft_scheduling::start(ctx, data).await;
    misc::start(ctx, data).await;
    remindme::start(ctx, data).await;
    reposts::start(ctx, data).await;
    riot::start(ctx, data).await;
    saturday::start(ctx, data).await;
    tags::start(ctx, data).await;
    ten_minute_channel::start(ctx, data).await;
    users::start(ctx, data).await;
    voice_logging::start(ctx, data).await;
    wow::start(ctx, data).await;
}
