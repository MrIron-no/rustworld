//! The commands that have landed. Phase 1: HELP, SHOWCOMMANDS (its level-0 view) and SHOWIGNORE ([`info`]); each is
//! the handler of its row of [`crate::dispatch::COMMANDS`].

pub mod info;

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
