//! The commands that have landed, by name: [`handler`] gives dispatch the one to run. Phase 1: HELP, SHOWCOMMANDS
//! (its level-0 view) and SHOWIGNORE ([`info`]).

pub mod info;

use crate::dispatch::Handler;

/// The handler of the command `name` (upper case), when its phase has landed.
pub fn handler(name: &str) -> Option<Handler> {
    match name {
        "HELP" => Some(info::help),
        "SHOWCOMMANDS" => Some(info::showcommands),
        "SHOWIGNORE" => Some(info::showignore),
        _ => None,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
