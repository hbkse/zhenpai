//! Helpers shared by cogs.

use std::fmt;

/// Return this from a command when the user's input was unusable in a way the
/// argument parser couldn't catch. The error handler answers with the same
/// message the Python bot used for ValueError.
#[derive(Debug)]
pub struct ArgsError(pub String);

impl fmt::Display for ArgsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ArgsError {}
