//! Helpers shared by features.

use std::fmt;

use poise::serenity_prelude as serenity;

use crate::bot::Error;

/// Return this from a command when the user's input was unusable in a way the
/// argument parser couldn't catch. The error handler answers with a generic
/// "something wrong with the arguments" message.
#[derive(Debug)]
pub struct ArgsError(pub String);

impl fmt::Display for ArgsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ArgsError {}

/// The HTTP status of a request Discord refused.
pub fn boxed_http_status(e: &Error) -> Option<u16> {
    e.downcast_ref::<serenity::Error>().and_then(http_status)
}

pub fn http_status(e: &serenity::Error) -> Option<u16> {
    match e {
        serenity::Error::Http(serenity::HttpError::UnsuccessfulRequest(resp)) => {
            Some(resp.status_code.as_u16())
        }
        _ => None,
    }
}
