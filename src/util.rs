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

/// Cut text to at most `max` characters.
pub fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut short: String = text.chars().take(max - 1).collect();
    short.push('…');
    short
}

/// Stop names like "_____" from being read as Markdown.
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(c, '\\' | '*' | '_' | '~' | '`' | '|' | '[' | ']') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}
