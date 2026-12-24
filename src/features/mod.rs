//! One module per feature. Every module exposes the same three hooks:
//!
//! - `commands()`  the module's poise commands
//! - `on_event()`  called for every gateway event (messages, voice state, ...)
//! - `start()`     called once after the first Ready, to spawn background loops
//!
//! Modules keep any in-memory state in their own statics; nothing here needs
//! to change when a module's internals do.

use poise::serenity_prelude as serenity;

use crate::bot::{Command, Data};
use crate::util::boxed_http_status;

pub mod activity;
pub mod admin;
pub mod apex;
pub mod claude;
pub mod misc;
pub mod remindme;
pub mod reposts;
pub mod saturday;
pub mod scryfall;
pub mod tags;
pub mod ten_minute_channel;
pub mod voice_logging;
pub mod wow;

pub fn commands() -> Vec<Command> {
    let mut all = Vec::new();
    all.extend(activity::commands());
    all.extend(admin::commands());
    all.extend(apex::commands());
    all.extend(claude::commands());
    all.extend(misc::commands());
    all.extend(remindme::commands());
    all.extend(reposts::commands());
    all.extend(saturday::commands());
    all.extend(scryfall::commands());
    all.extend(tags::commands());
    all.extend(ten_minute_channel::commands());
    all.extend(voice_logging::commands());
    all.extend(wow::commands());
    all
}

pub async fn on_event(ctx: &serenity::Context, event: &serenity::FullEvent, data: &Data) {
    macro_rules! dispatch {
        ($($m:ident),*) => {$(
            if let Err(e) = $m::on_event(ctx, event, data).await {
                let (module, event) = (stringify!($m), event.snake_case_name());
                // No permission, or the message is already gone: nothing is broken,
                // so don't alert the owner.
                if matches!(boxed_http_status(&e), Some(403 | 404)) {
                    tracing::warn!("{module} failed handling {event}: {e}");
                } else {
                    tracing::error!("{module} failed handling {event}: {e}");
                }
            }
        )*};
    }
    dispatch!(
        activity,
        admin,
        apex,
        claude,
        misc,
        remindme,
        reposts,
        saturday,
        scryfall,
        tags,
        ten_minute_channel,
        voice_logging,
        wow
    );
}

pub async fn start_background_tasks(ctx: &serenity::Context, data: &Data) {
    activity::start(ctx, data).await;
    admin::start(ctx, data).await;
    apex::start(ctx, data).await;
    claude::start(ctx, data).await;
    misc::start(ctx, data).await;
    remindme::start(ctx, data).await;
    reposts::start(ctx, data).await;
    saturday::start(ctx, data).await;
    scryfall::start(ctx, data).await;
    tags::start(ctx, data).await;
    ten_minute_channel::start(ctx, data).await;
    voice_logging::start(ctx, data).await;
    wow::start(ctx, data).await;
}
