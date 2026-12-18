//! User pools: batches of users a module introduces through the core, owns and acts as.
//!
//! A module that needs many users of its own (mod.cloner's clones, for instance) asks the core for them with
//! [`crate::Ctx::spawn_users`], one [`UserSpec`] per user. Each spec carries a `tag`, the module's own id for the user,
//! which every [`PoolEvent`] about the user echoes. The core introduces the users, like it does a module's pseudo-user:
//! a module never introduces a user itself.
//!
//! # Checks at the call
//!
//! `spawn_users` takes a batch whole or refuses it whole, with nothing sent:
//!
//! - [`SpawnError::NotAllowed`]: the grant lacks `pseudo`, or `account.set` for a user logged in to an account at
//!   introduce ([`crate::scope::check_introduce`], for every user of the batch); or the network config has no service
//!   grant for this member at all;
//! - [`SpawnError::Invalid`]: a malformed nick, ident or host (the checks of temporary pseudo-users), a real name,
//!   user modes over its bound ([`MAX_REALNAME`], [`MAX_UMODES`]), an account name ircu3 does not accept
//!   ([`ircu3_core::rules::valid_account`]; a hot upgrade restores only users within the same bounds), or a tag given
//!   twice in the batch;
//! - [`SpawnError::NotLinked`]: the link is not ready;
//! - [`SpawnError::TooMany`]: the batch does not fit the network grant's `max_pseudo_users` (see below); a grant
//!   of `max_pseudo_users = 0` gives `TooMany { fit: 0 }`;
//! - [`SpawnError::Host`]: the host's request queue is full, or the host is gone.
//!
//! The real names are sanitised ([`rustworld_util::text::sanitize`]).
//!
//! # Counting users
//!
//! ircu3 limits the users a service member has at once to its grant's `max_pseudo_users`. The users RustWorld has
//! are its member's users in the latest live state (modules' pseudo-users, temporary users and landed pool users
//! alike), plus the users on their way that the state does not show yet: every module's pool users still pending
//! ([`PoolShared`] counts them from the call on) and the core's own introductions in flight. A batch fits when its size
//! is at most the grant minus all of those; [`SpawnError::TooMany`] says how many would fit now. The count is
//! conservative: a user on its way is always counted in at least one of the two (see [`PoolShared`]), and may briefly
//! be counted in both. [`crate::Ctx::pool_fit`] tells how many would fit now; [`grant_fit`] computes the same from a
//! state alone, for the users on their way the caller knows of. ircu3 stays the authority, and a user it refuses comes back as [`PoolEvent::Refused`].
//!
//! # Acting as a pool user
//!
//! Once a user has landed ([`PoolEvent::Landed`]), the module acts as it with ordinary submits (`Join`, `Part`,
//! `Message`, `Quit`, ... with [`rustworld_mesh::Source::Pseudo`] of its session): the scope check counts the
//! instance's landed pool users as its own, like its pseudo-user. [`crate::Ctx::pool_users`] lists them;
//! [`crate::Ctx::quit_user`] has the core quit one, [`crate::Ctx::quit_users`] many in one request.
//!
//! # The tracker
//!
//! [`PoolUsers`] is one instance's bookkeeping, owned by the core actor: the spawns still pending (tag → spec,
//! session, introduce id, deadline) and the landed users (session → spec, with its tag). It does no I/O and reads no
//! clock: the actor passes the state and the time in, and turns what the tracker returns into actions and
//! [`PoolEvent`]s. A user lands when its session is a user in the **state** (a confirmed introduce is not enough, as
//! for a pseudo-user), is refused when its introduce is refused or it does not land within [`POOL_LAND_TIMEOUT`] (of
//! the start of its tracking, then of its introduce), and is gone when its session leaves the state.
//!
//! Every change to the tracker updates the instance's share of [`PoolShared`] itself, so the two never drift apart:
//! the actor never settles a reservation or a landed session by hand. Dropping (or [`PoolUsers::forget`]ting) the
//! tracker releases everything it still holds.
//!
//! [`PoolEvent`]: crate::PoolEvent
//! [`PoolEvent::Landed`]: crate::PoolEvent::Landed
//! [`PoolEvent::Refused`]: crate::PoolEvent::Refused

use std::collections::BTreeSet;
use std::net::IpAddr;
use std::time::Duration;

use rustworld_mesh::{PseudoSpec, SessionId, State};
use rustworld_util::text::sanitize;
use serde::{Deserialize, Serialize};

use crate::ctx::SubmitError;
use crate::scope::{self, Scope};
use crate::temp_pseudo::check_identity;

mod shared;
mod tracker;

pub use shared::{PoolShared, Reservation, SpawnRequest};
pub use tracker::PoolUsers;

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests_restore;

/// How long a pool user may take to be in the state: from the start of its tracking, and again from the submit of
/// its introduce.
pub const POOL_LAND_TIMEOUT: Duration = Duration::from_secs(10);

/// One user of a pool, as the module asks for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserSpec {
    /// The module's own id for the user, echoed in every [`PoolEvent`] about it. Unique among the instance's pool
    /// users, pending or landed.
    ///
    /// [`PoolEvent`]: crate::PoolEvent
    pub tag: u64,
    /// Nickname.
    pub nick: String,
    /// Ident (username).
    pub ident: String,
    /// Hostname.
    pub host: String,
    /// The address the network shows. `None`: [`rustworld_mesh::DEFAULT_PSEUDO_IP`].
    pub ip: Option<IpAddr>,
    /// Real name (gecos).
    pub realname: String,
    /// User modes, e.g. `"+i"`; the network grant's `umodes` must allow them.
    pub umodes: String,
    /// The account the user is logged in to at introduce (needs `account.set`). `None`: none.
    pub account: Option<String>,
    /// Whether the network shows the user as connected over TLS (`+z`). `true` unless the module opts out; a spec
    /// handed over without the field reads as `true`.
    #[serde(default = "tls_default")]
    pub tls: bool,
}

/// [`UserSpec::tls`] of a spec handed over without it.
fn tls_default() -> bool {
    true
}

impl UserSpec {
    /// The `Introduce` spec of this user with `session`.
    fn pseudo(&self, session: SessionId) -> PseudoSpec {
        PseudoSpec {
            tls: self.tls,
            session,
            nick: self.nick.clone(),
            ident: self.ident.clone(),
            host: self.host.clone(),
            realname: self.realname.clone(),
            umodes: self.umodes.clone(),
            ip: self.ip,
            account: self.account.clone(),
        }
    }
}

/// Why [`crate::Ctx::spawn_users`] or [`crate::Ctx::quit_user`] did nothing. Nothing was sent.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SpawnError {
    /// The module's grant does not allow it (`pseudo`, or `account.set` for an account), the network grants this
    /// member no pseudo-users, or the session is not one of the module's pool users.
    #[error("user pool: not allowed: {0}")]
    NotAllowed(String),
    /// The batch does not fit the network grant's `max_pseudo_users`; `fit` users would fit now.
    #[error("user pool: too many users, {fit} would fit")]
    TooMany {
        /// How many users would fit now.
        fit: usize,
    },
    /// A malformed nick, ident or host, a real name, user modes or account name too long, or a tag given twice.
    #[error("user pool: {0}")]
    Invalid(String),
    /// The link is not ready.
    #[error("user pool: not linked")]
    NotLinked,
    /// The host's request queue is full, or the host is gone.
    #[error(transparent)]
    Host(SubmitError),
}

/// The synchronous checks of `spawn_users` on the users themselves (see the module docs): every user is allowed by
/// `granted` and well-formed, and no tag is given twice. Returns the users with their real names sanitised.
pub(crate) fn prepare(
    instance: &str,
    granted: &BTreeSet<Scope>,
    users: Vec<UserSpec>,
) -> Result<Vec<UserSpec>, SpawnError> {
    let mut tags = BTreeSet::new();
    for user in &users {
        scope::check_introduce(instance, granted, &user.pseudo(SessionId(0)))
            .map_err(|e| SpawnError::NotAllowed(e.to_string()))?;
        validate(user).map_err(SpawnError::Invalid)?;
        if !tags.insert(user.tag) {
            return Err(SpawnError::Invalid(format!("tag {} given twice", user.tag)));
        }
    }
    Ok(users
        .into_iter()
        .map(|u| UserSpec {
            realname: sanitize(&u.realname),
            ..u
        })
        .collect())
}

/// The longest real name of a pool user, in bytes (before sanitising).
pub const MAX_REALNAME: usize = 512;
/// The longest user modes of a pool user, in bytes.
pub const MAX_UMODES: usize = 64;

/// The checks a pool user's spec must pass, at spawn ([`prepare`]) and at a hot upgrade's restore alike: a
/// well-formed nick, ident and host, a real name of at most [`MAX_REALNAME`] bytes, user modes of at most
/// [`MAX_UMODES`] and an account name ircu3 accepts ([`ircu3_core::rules::valid_account`]: at most
/// [`ircu3_core::rules::ACCOUNTLEN`] bytes). `Err` says what is wrong.
fn validate(spec: &UserSpec) -> Result<(), String> {
    check_identity(&spec.nick, &spec.ident, &spec.host)?;
    if spec.realname.len() > MAX_REALNAME {
        return Err(format!("real name longer than {MAX_REALNAME} bytes"));
    }
    if spec.umodes.len() > MAX_UMODES {
        return Err(format!("user modes longer than {MAX_UMODES} bytes"));
    }
    if let Some(account) = &spec.account
        && !ircu3_core::rules::valid_account(account)
    {
        return Err(format!(
            "account name {account:?} not accepted by the network (1 to {} letters, digits or -_.[]\\`^{{}}|)",
            ircu3_core::rules::ACCOUNTLEN
        ));
    }
    Ok(())
}

/// Whether `spec`, handed over by a hot upgrade, may be restored: it passes [`validate`], as at spawn.
fn restorable(spec: &UserSpec) -> bool {
    validate(spec).is_ok()
}

/// The network grant's `max_pseudo_users` for service member `member` in `state`; `None` without a config or a
/// grant for it.
pub(crate) fn max_pseudo_users(state: &State, member: &str) -> Option<u16> {
    let net = state.network.as_ref()?;
    net.services
        .iter()
        .find(|g| g.member == member)
        .map(|g| g.max_pseudo_users)
}

/// How many users of service member `member` (by name in the network config) `state` holds; 0 without a config.
pub(crate) fn users_on_member(state: &State, member: &str) -> usize {
    let Some(id) = state
        .network
        .as_ref()
        .and_then(|net| net.members.iter().find(|m| m.name == member))
        .map(|m| m.id)
    else {
        return 0;
    };
    state
        .users
        .values()
        .filter(|u| u.owner.server == id)
        .count()
}

/// How many more users of service member `member` fit its network grant in `state` with `pending` more on their
/// way: the grant's `max_pseudo_users` less the member's users in `state` and `pending`; 0 without a network config
/// or a grant for the member. [`crate::Ctx::pool_fit`] counts the users on their way itself.
pub fn grant_fit(state: &State, member: &str, pending: usize) -> usize {
    max_pseudo_users(state, member)
        .map_or(0, |max| fit(max, users_on_member(state, member) + pending))
}

/// How many more users fit a grant of `max` users when `in_use` are had or on their way.
pub(crate) fn fit(max: u16, in_use: usize) -> usize {
    usize::from(max).saturating_sub(in_use)
}

/// Whether module `instance` may act as a session: `pseudo`, its pseudo-user if introduced, or one of its landed pool
/// users in `pool`. The predicate [`crate::scope::check`] takes; each answer is a lookup, never a copy of the pool.
pub(crate) fn owner<'a>(
    pool: &'a PoolShared,
    instance: &'a str,
    pseudo: Option<SessionId>,
) -> impl Fn(SessionId) -> bool + 'a {
    move |session| Some(session) == pseudo || pool.owns(instance, session)
}
