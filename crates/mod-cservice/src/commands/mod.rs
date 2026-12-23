//! The commands that have landed. Phase 1: HELP, SHOWCOMMANDS (its level-0 view) and SHOWIGNORE ([`info`]). Phase 3:
//! LOGIN ([`login`]), NEWPASS, SUSPENDME and HELLO ([`account`]). Each is the handler of its row of [`crate::dispatch::COMMANDS`].

pub mod access;
pub mod account;
pub mod chaninfo;
pub mod common;
pub mod force;
pub mod info;
pub mod login;
pub mod status;
pub mod verify;

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
