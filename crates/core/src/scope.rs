//! Action scopes (ircu3 scope names) and local grant checks.
//!
//! # Permission model
//!
//! RustWorld joins the ircu3 mesh as a service member, and ircu3 gives that member a single **grant**: the set of
//! scopes (`channel.kick`, `user.kill`, `gline`, ...) it may use, plus nicks, a pseudo-user limit and user modes.
//! ircu3 is the authority: it re-checks the grant when it applies each action, and the grant can change at any time.
//!
//! Several modules share that one member, so RustWorld divides the grant among them. An operator lists the `scopes`
//! each module instance may use in `rustworld.toml`; the module's manifest says which it wants, and the instance
//! holds the intersection. A module can never hold a scope the operator did not give it, and a scope outside the
//! member's own grant is refused by ircu3 regardless of what is configured here. The scope names are exactly ircu3's
//! strings, with no translation table.
//!
//! The local check exists so that one module cannot act beyond its own subset (or as another module's pseudo-user),
//! and so a refusal is immediate and names the missing scope instead of coming back later from the mesh.
//!
//! # What [`check`] enforces
//!
//! Every action a module submits passes [`check`] before it reaches the mesh:
//! - `Introduce` and `DirectedReply` are core-only and always refused. The core introduces each module's pseudo-user
//!   itself (see [`crate::presence`]), with a session from the backend's `NewSession`: a module never chooses a
//!   session;
//! - every `Source::Pseudo(s)` and `Source::PseudoAct(s)` and every `session` actor field (`Quit`, `Join`, `Part`) must be one of the module's
//!   own sessions: its pseudo-user or one of its landed pool users (so a module may `Quit` either);
//! - the module's grant must hold every scope [`required`] returns (the local scope table in
//!   [`rustworld_mesh::Action::required_scope_name`] plus its extras).
//!
//! [`check_introduce`] checks the scopes of an introduction the core makes for a module: `pseudo`, and `account.set`
//! for a user logged in to an account at introduce.
//!
//! `Source::Server` is invalid for `Introduce`, `Quit`, `Join` and `Part`; the type system enforces it, as those
//! actions carry a pseudo-user `session` and no `Source`. It is refused for `Invite` and `Silence` (an invite and a
//! SILENCE list are a user's) and for a `WALLCHOPS` message.

use std::collections::BTreeSet;
use std::fmt;
use std::str::FromStr;

use rustworld_mesh::{Action, MsgKind, MsgTarget, PseudoSpec, SessionId, Source};

/// A scope, named exactly as in ircu3 (`ircu3_core::service::Scope`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Scope {
    /// `pseudo`
    Pseudo,
    /// `channel.mode`
    ChannelMode,
    /// `channel.opmode`
    ChannelOpmode,
    /// `channel.clearmode`
    ChannelClearmode,
    /// `channel.kick`
    ChannelKick,
    /// `channel.topic`
    ChannelTopic,
    /// `channel.invite`: an `Invite` on the grant's authority (`Source::PseudoAct`); one from a pseudo-user acting as
    /// a user needs only `pseudo` (with this scope ircu3 also lets it invite without being a channel operator). An
    /// invite from the server is refused whatever the grant ([`ScopeError::ServerInvite`]).
    ChannelInvite,
    /// `channel.register`
    ChannelRegister,
    /// `account.set`
    AccountSet,
    /// `user.mode`
    UserMode,
    /// `user.kill`
    UserKill,
    /// `gline`
    Gline,
    /// `jupe`
    Jupe,
    /// `broadcast`
    Broadcast,
    /// `wallops`
    Wallops,
    /// `server.notice`
    ServerNotice,
    /// `query.answer`
    QueryAnswer,
    /// `sasl.answer`
    SaslAnswer,
    /// `sline`: reserved. In ircu3 it makes the member the network's spam filter (S-lines and the verdicts on held
    /// messages); no RustWorld action requires it.
    Sline,
    /// `user.opmode`: a server-sourced user `OPMODE` (`UserOpMode`): make a user an operator, remove its operator
    /// status, or hide its host.
    UserOpmode,
    /// `channel.join`: reserved. In ircu3 a pseudo-user joining an existing channel under it skips the join checks
    /// (bans, `+i`, `+k`, `+l`, `+r`, `+Z`); no RustWorld action requires it.
    ChannelJoin,
    /// `channel.burst`: a `BurstJoin` (a pseudo-user enters a channel as one member of a `BURST`, with op, voice and
    /// modes); the core burst-joins every pseudo-user's configured channels with it.
    ChannelBurst,
    /// `channel.burst.ts`: with `channel.burst`, a `BurstJoin` with a TS older than the channel's, which wipes the
    /// channel's modes and members' status. RustWorld asks for it whenever a `BurstJoin` names a TS.
    ChannelBurstTs,
    /// `query.xquery`: an `XQuery` (ircu2's `XQUERY` to a server, e.g. `ISUSER` to GNUWorld's channel service), whose
    /// `XREPLY` lines come back; [`Ctx::account_id`](crate::Ctx::account_id) uses it.
    QueryXquery,
    /// `account.lookup`: an `AccountLookup` (an account's name and ID from the network's policy backend);
    /// [`Ctx::account_id`](crate::Ctx::account_id) uses it.
    AccountLookup,
    /// `channel.ts`: reserved. In ircu3 (rules version 2) a `ModeTs` or `OpModeTs` with a non-zero timestamp needs it
    /// with `channel.mode` or `channel.opmode`; no RustWorld action requires it yet.
    ChannelTs,
    /// `user.tls.fingerprint`: reading users' TLS client certificate fingerprints (rules version 2), through
    /// [`Ctx::tls_fingerprint`](crate::Ctx::tls_fingerprint). No action needs it. As ircu3's
    /// `ServiceCore::tls_fingerprint`, the adapter hands over fingerprints only while the member's grant holds it.
    UserTlsFingerprint,
}

impl Scope {
    /// Every scope.
    pub const ALL: [Scope; 27] = [
        Scope::Pseudo,
        Scope::ChannelMode,
        Scope::ChannelOpmode,
        Scope::ChannelClearmode,
        Scope::ChannelKick,
        Scope::ChannelTopic,
        Scope::ChannelInvite,
        Scope::ChannelRegister,
        Scope::AccountSet,
        Scope::UserMode,
        Scope::UserKill,
        Scope::Gline,
        Scope::Jupe,
        Scope::Broadcast,
        Scope::Wallops,
        Scope::ServerNotice,
        Scope::QueryAnswer,
        Scope::SaslAnswer,
        Scope::Sline,
        Scope::UserOpmode,
        Scope::ChannelJoin,
        Scope::ChannelBurst,
        Scope::ChannelBurstTs,
        Scope::QueryXquery,
        Scope::AccountLookup,
        Scope::ChannelTs,
        Scope::UserTlsFingerprint,
    ];

    /// The ircu3 scope string.
    pub fn as_str(self) -> &'static str {
        match self {
            Scope::Pseudo => "pseudo",
            Scope::ChannelMode => "channel.mode",
            Scope::ChannelOpmode => "channel.opmode",
            Scope::ChannelClearmode => "channel.clearmode",
            Scope::ChannelKick => "channel.kick",
            Scope::ChannelTopic => "channel.topic",
            Scope::ChannelInvite => "channel.invite",
            Scope::ChannelRegister => "channel.register",
            Scope::AccountSet => "account.set",
            Scope::UserMode => "user.mode",
            Scope::UserKill => "user.kill",
            Scope::Gline => "gline",
            Scope::Jupe => "jupe",
            Scope::Broadcast => "broadcast",
            Scope::Wallops => "wallops",
            Scope::ServerNotice => "server.notice",
            Scope::QueryAnswer => "query.answer",
            Scope::SaslAnswer => "sasl.answer",
            Scope::Sline => "sline",
            Scope::UserOpmode => "user.opmode",
            Scope::ChannelJoin => "channel.join",
            Scope::ChannelBurst => "channel.burst",
            Scope::ChannelBurstTs => "channel.burst.ts",
            Scope::QueryXquery => "query.xquery",
            Scope::AccountLookup => "account.lookup",
            Scope::ChannelTs => "channel.ts",
            Scope::UserTlsFingerprint => "user.tls.fingerprint",
        }
    }
}

impl fmt::Display for Scope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// An unknown scope string.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown scope `{0}`")]
pub struct UnknownScope(pub String);

impl FromStr for Scope {
    type Err = UnknownScope;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Scope::ALL
            .into_iter()
            .find(|scope| scope.as_str() == s)
            .ok_or_else(|| UnknownScope(s.to_owned()))
    }
}

/// Why an action was refused locally.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ScopeError {
    /// The module's grant lacks a scope the action requires.
    #[error("scope: {scope} not granted to {instance}")]
    NotGranted {
        /// The missing scope.
        scope: Scope,
        /// The module instance.
        instance: String,
    },
    /// The action is authored as, or acts through, a pseudo-user the module does not own.
    #[error("source: session {session} is not owned by {instance}")]
    NotOwned {
        /// The session (printed as 32 hex digits).
        session: SessionId,
        /// The module instance.
        instance: String,
    },
    /// The action (named here) is submitted by the core only: `introduce` or `directed reply`.
    #[error("action: {0} is core-only")]
    CoreOnly(&'static str),
    /// An `Invite` with `Source::Server`: an invite comes from a user (ircu2 refuses one from a server, and ircu3 a
    /// service member's), so a module invites as its pseudo-user (`Source::PseudoAct` or `Source::Pseudo`).
    #[error("source: an invite needs a pseudo-user, not the server")]
    ServerInvite,
    /// A `Silence` with `Source::Server`: a SILENCE list is a user's (ircu2 refuses a server's `SILENCE`), so a module
    /// changes its pseudo-user's (`Source::Pseudo` or `Source::PseudoAct`).
    #[error("source: a silence needs a pseudo-user, not the server")]
    ServerSilence,
    /// A `Message` of `MsgKind::Wallchops` from the server or to a target that is not a channel: a `WALLCHOPS` goes
    /// to a channel's operators, and ircu3 sends it from a pseudo-user only (it refuses a server's).
    #[error("message: a WALLCHOPS goes from a pseudo-user to a channel")]
    WallchopsShape,
    /// The action requires a scope this build does not know (a bug); refused, fail closed.
    #[error("scope: action requires unknown scope `{0}`")]
    UnknownScope(String),
}

/// The scopes `action` requires locally: the table scope, then any extras. Empty for `DirectedReply` (core-only,
/// refused by [`check`]). Every name the mesh returns should be a known scope; an unknown one (a bug) fails closed as
/// [`ScopeError::UnknownScope`], so the action is refused rather than allowed without that scope.
pub fn required(action: &Action) -> Result<Vec<Scope>, ScopeError> {
    parse_required(
        action
            .required_scope_name()
            .into_iter()
            .chain(action.extra_scope_names()),
    )
}

/// Parses required scope names; the first unknown name is an error.
fn parse_required<'a>(names: impl IntoIterator<Item = &'a str>) -> Result<Vec<Scope>, ScopeError> {
    names
        .into_iter()
        .map(|name| {
            name.parse::<Scope>()
                .map_err(|_| ScopeError::UnknownScope(name.to_owned()))
        })
        .collect()
}

/// The pseudo-user `action` is authored as or acts through, if any. `Introduce` (core-only) has none.
fn actor(action: &Action) -> Option<SessionId> {
    match action {
        Action::Quit { session, .. }
        | Action::Join { session, .. }
        | Action::BurstJoin { session, .. }
        | Action::Part { session, .. } => Some(*session),
        Action::Message { source, .. }
        | Action::Mode { source, .. }
        | Action::OpMode { source, .. }
        | Action::ClearMode { source, .. }
        | Action::Kick { source, .. }
        | Action::Topic { source, .. }
        | Action::Kill { source, .. }
        | Action::Gline { source, .. }
        | Action::GlineRemove { source, .. }
        | Action::Jupe { source, .. }
        | Action::Unjupe { source, .. }
        | Action::Invite { source, .. }
        | Action::Wallops { source, .. }
        | Action::Silence { source, .. } => source.session(),
        Action::Introduce(_)
        | Action::AccountSet { .. }
        | Action::UserOpMode { .. }
        | Action::CheckReply { .. }
        | Action::DirectedReply { .. }
        | Action::AccountLookup { .. }
        | Action::XQuery { .. } => None,
    }
}

/// Checks that module `instance`, holding `granted`, may submit `action`. `owns` answers whether the module owns a
/// session and may act as it: its pseudo-user, if introduced, or one of its landed pool users (see [`crate::pool`]).
pub fn check(
    instance: &str,
    granted: &BTreeSet<Scope>,
    owns: &dyn Fn(SessionId) -> bool,
    action: &Action,
) -> Result<(), ScopeError> {
    match action {
        Action::Introduce(_) => return Err(ScopeError::CoreOnly("introduce")),
        Action::DirectedReply { .. } => return Err(ScopeError::CoreOnly("directed reply")),
        Action::Invite {
            source: Source::Server,
            ..
        } => return Err(ScopeError::ServerInvite),
        Action::Silence {
            source: Source::Server,
            ..
        } => return Err(ScopeError::ServerSilence),
        Action::Message {
            source,
            target,
            kind: MsgKind::Wallchops,
            ..
        } if *source == Source::Server || !matches!(target, MsgTarget::Channel(_)) => {
            return Err(ScopeError::WallchopsShape);
        }
        _ => {}
    }
    if let Some(session) = actor(action)
        && !owns(session)
    {
        return Err(ScopeError::NotOwned {
            session,
            instance: instance.to_owned(),
        });
    }
    require_granted(instance, granted, action)
}

/// Checks that the core may introduce `spec` for module `instance` holding `granted`: every scope [`required`] returns
/// for the introduction, `pseudo` and, for a user logged in to an account at introduce, `account.set`.
pub fn check_introduce(
    instance: &str,
    granted: &BTreeSet<Scope>,
    spec: &PseudoSpec,
) -> Result<(), ScopeError> {
    require_granted(instance, granted, &Action::Introduce(spec.clone()))
}

/// Refuses `action` with the first scope [`required`] returns that `granted` lacks.
fn require_granted(
    instance: &str,
    granted: &BTreeSet<Scope>,
    action: &Action,
) -> Result<(), ScopeError> {
    for scope in required(action)? {
        if !granted.contains(&scope) {
            return Err(ScopeError::NotGranted {
                scope,
                instance: instance.to_owned(),
            });
        }
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
