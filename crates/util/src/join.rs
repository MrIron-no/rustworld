//! Whether a client may join a channel under the network's client-side join rules: the checks a service applies
//! before joining one of its own clients, so that it never joins where an ordinary client would be refused.
//!
//! [`join_allowed`] reads the replicated state records ([`Channel`] and [`User`] from `ircu3_core::state`) directly;
//! this crate already depends on `ircu3_core`, so no separate input type is needed. The network's hidden-host suffix
//! lives in the network config rather than on either record, so the caller passes it
//! (`ircu3_core::rules::settings(state).hidden_host`); passing `None` leaves the hidden host out of the ban check.
//!
//! `ircu3_core::rules::can_join` is not used as a whole: it follows the server's order and lets an invite or a ban
//! exception through, and refuses a key only when the given one differs. A service joining its own clients does as
//! GNUWorld's cloner does instead: no invites, no ban exceptions, and any key refuses. The ban step itself is the
//! server's ([`is_banned_v2`]), so bans match exactly as they would for the user's own join.

use std::borrow::Cow;

use ircu3_core::netconfig::NetSettings;
use ircu3_core::rules::is_banned_v2;
use ircu3_core::state::{Channel, User};

use crate::irc::casefold;

/// Why [`join_allowed`] refuses a join.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum JoinRefusal {
    /// The user is already a member of the channel.
    #[error("already on the channel")]
    AlreadyMember,
    /// The channel is invite only (`+i`).
    #[error("invite only")]
    InviteOnly,
    /// The channel has a key (`+k`).
    #[error("key set")]
    Key,
    /// The channel has a limit (`+l`) it has already reached.
    #[error("channel full")]
    Full,
    /// The channel admits only users with an account (`+r`) and the user has none.
    #[error("registered users only")]
    RegisteredOnly,
    /// The channel admits only TLS users (`+Z`) and the user is not on TLS.
    #[error("TLS users only")]
    TlsOnly,
    /// A ban on the channel matches the user.
    #[error("banned")]
    Banned,
}

/// Whether `user` may join `channel`, checking in order: membership, `+i`, `+k`, `+l`, `+r`, `+Z`, then the bans.
/// Invites and ban exceptions are not consulted, so a refusal is final whatever the channel's lists hold.
///
/// A channel with a limit is full once its member count has reached the limit (`members >= limit`), the server's
/// rule; a join that would bring the count to the limit is still allowed. GNUWorld's cloner tests `limit < size`
/// instead, which lets one more client in than the server would.
///
/// The bans are checked by the server's own matcher, `ircu3_core::rules::is_banned_v2` without exceptions, with
/// `hidden_host` as the network's hidden-host suffix. A ban mask is split at its last `@` (a mask without one matches
/// nobody): the part before must match `nick!ident`, and the host part refuses the user when it is an IP mask (CIDR,
/// IPv4 or IPv6) containing the user's IP, or matches the displayed host, the IP as normalized text, or, for a user with
/// an account, the other of its real host and its hidden host `<account>.<hidden_host>`. So a user with an account is
/// refused by a ban on either host whatever its `+x`. With `hidden_host` `None` the user is matched as if it had no
/// account: its real host and IP only. Matching uses RFC 1459 casefolding.
pub fn join_allowed(
    channel: &Channel,
    user: &User,
    hidden_host: Option<&str>,
) -> Result<(), JoinRefusal> {
    let modes = &channel.modes;
    if user.channels.contains(&casefold(&channel.name)) {
        return Err(JoinRefusal::AlreadyMember);
    }
    if modes.invite_only {
        return Err(JoinRefusal::InviteOnly);
    }
    if modes.key.is_some() {
        return Err(JoinRefusal::Key);
    }
    if modes
        .limit
        .is_some_and(|limit| channel.members.len() >= usize::try_from(limit).unwrap_or(usize::MAX))
    {
        return Err(JoinRefusal::Full);
    }
    if modes.reg_only && user.account.is_none() {
        return Err(JoinRefusal::RegisteredOnly);
    }
    if modes.tls_only && !user.umodes.tls {
        return Err(JoinRefusal::TlsOnly);
    }
    if banned(channel, user, hidden_host) {
        return Err(JoinRefusal::Banned);
    }
    Ok(())
}

/// Whether a ban on `channel` matches `user` (see [`join_allowed`]).
fn banned(channel: &Channel, user: &User, hidden_host: Option<&str>) -> bool {
    let (user, hidden_host) = match hidden_host {
        Some(suffix) => (Cow::Borrowed(user), suffix.to_owned()),
        None if user.account.is_some() => {
            let mut plain = user.clone();
            plain.account = None;
            (Cow::Owned(plain), String::new())
        }
        None => (Cow::Borrowed(user), String::new()),
    };
    let settings = NetSettings {
        hidden_host,
        ..NetSettings::default()
    };
    is_banned_v2(channel, &user, &settings, false)
}

#[cfg(test)]
mod tests;
