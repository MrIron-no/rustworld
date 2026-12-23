//! The commands that have landed. Phase 1: HELP, SHOWCOMMANDS and SHOWIGNORE ([`info`]). Phase 3: LOGIN ([`login`]),
//! NEWPASS, SUSPENDME and HELLO ([`account`]). Phase 4: ACCESS ([`access`]), CHANINFO and INFO ([`chaninfo`]), STATUS
//! ([`status`]), ISREG and VERIFY ([`verify`]), FORCE and UNFORCE ([`force`]), SHOWCOMMANDS' per-channel view, and
//! what they share ([`common`]). Phase 5: OP, DEOP, VOICE and DEVOICE ([`op`]). Each is the handler of its row of
//! [`crate::dispatch::COMMANDS`].

pub mod access;
pub mod account;
pub mod chaninfo;
pub mod common;
pub mod force;
pub mod info;
pub mod login;
pub mod op;
pub mod status;
pub mod verify;

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
