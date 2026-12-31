//! The commands that have landed. Phase 1: HELP, SHOWCOMMANDS and SHOWIGNORE ([`info`]). Phase 3: LOGIN ([`login`]),
//! NEWPASS, SUSPENDME and HELLO ([`account`]). Phase 4: ACCESS ([`access`]), CHANINFO and INFO ([`chaninfo`]), STATUS
//! ([`status`]), ISREG and VERIFY ([`verify`]), FORCE and UNFORCE ([`force`]), SHOWCOMMANDS' per-channel view, and
//! what they share ([`common`]). Phase 5: OP, DEOP, VOICE and DEVOICE ([`op`]), INVITE ([`invite`]), TOPIC
//! ([`topic`]), MODE and CLEARMODE ([`mode`]), KICK ([`kick`]), JOIN and PART ([`joinpart`]). Phase 6: ADDUSER
//! ([`adduser`]), REMUSER ([`remuser`]), MODINFO ([`modinfo`]), SUSPEND and UNSUSPEND
//! ([`suspend`]) and ADDCOMMENT ([`addcomment`]), their responses of RustWorld's own ([`responses`]). Phase 7: SET
//! ([`set`]). Each is the handler of its row of [`crate::dispatch::COMMANDS`].

pub mod access;
pub mod account;
pub mod addcomment;
pub mod adduser;
pub mod chaninfo;
pub mod common;
pub mod force;
pub mod info;
pub mod invite;
pub mod joinpart;
pub mod kick;
pub mod login;
pub mod mode;
pub mod modinfo;
pub mod op;
pub mod remuser;
pub mod responses;
pub mod set;
pub mod status;
pub mod suspend;
pub mod topic;
pub mod verify;

#[cfg(test)]
#[allow(clippy::unwrap_used)]
pub(crate) mod acltest;
#[cfg(test)]
#[allow(clippy::unwrap_used)]
pub(crate) mod chantest;

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
