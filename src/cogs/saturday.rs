use poise::serenity_prelude as serenity;

use crate::bot::{Command, Data, Error};

pub fn commands() -> Vec<Command> {
    vec![]
}

pub async fn on_event(_ctx: &serenity::Context, _event: &serenity::FullEvent, _data: &Data) -> Result<(), Error> {
    Ok(())
}

pub async fn start(_ctx: &serenity::Context, _data: &Data) {}
