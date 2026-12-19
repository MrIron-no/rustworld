//! Presence routing: pseudo-users, stealth names and inbound message dispatch.
//!
//! A module declares in its manifest how it appears on the network ([`Presence`]):
//!
//! - **Pseudo-user**: a real-looking user (nick, ident, host, channels) that the *core* introduces on the module's
//!   behalf and keeps alive across link loss. Users talk to it with ordinary `PRIVMSG`/`NOTICE`, and a module whose
//!   subscription includes `Message` also receives the messages sent to channels its pseudo-user is on. A module never
//!   chooses its own session; the backend allocates one and the core records which instance owns it.
//! - **Stealth name**: no user exists. Instead a message to `name@<this server>` (ircu2's `nick@server` routing) is
//!   delivered to the module that claimed `name`. Names are matched case-insensitively (RFC 1459 casefolding) and each
//!   may be claimed by one instance only. For every such message the core also submits a `DirectedReply` that tells
//!   ircu3 whether the name is known, so the sender gets the usual "no such nick" answer for an unknown name without
//!   any module involved. The reply is submitted *before* the message is delivered: ircu3 expects it promptly, and a
//!   slow module must not delay it. Stealth names are not part of the handover snapshot; they come back when the
//!   module registers again.
//! - **None**: nothing visible; the module only reacts to events, timers and the API.
//!
//! [`PresenceRouter`] is owned by the core actor. It does no I/O: every method returns the deliveries, actions or
//! [`PresenceStep`]s the actor performs.
//!
//! # Driving the introduce sequence
//!
//! On `Ready` (before modules receive `Ready`) the actor calls [`PresenceRouter::on_ready`] and runs the returned
//! steps **in order**:
//!
//! - [`PresenceStep::NeedSession`]: send `MeshCommand::NewSession` and await the reply (an await on the mesh
//!   backend's own task, never on a module), then call [`PresenceRouter::session_assigned`] and run the steps it
//!   returns, in order, before continuing with the rest;
//! - [`PresenceStep::Submit`]: submit the action as the core (no scope check: `Introduce` is core-only) and remember
//!   `action id → (instance, kind)`; when its outcome arrives, call [`PresenceRouter::on_outcome`] and run the steps
//!   it returns the same way;
//! - [`PresenceStep::SetPseudo`]: `ModuleHost::set_pseudo(instance, session)`;
//! - [`PresenceStep::Failed`]: force-fail the module.
//!
//! `session_assigned` returns the follow-up directly (`Submit(Introduce)`, then `SetPseudo(Some)`), so the only await
//! in the sequence is the one on `NewSession`.
//!
//! # Joining channels
//!
//! A new pseudo-user joins its configured channels only once it is a user in the **state**: after every state the
//! actor stores (each live update and each snapshot) it calls [`PresenceRouter::on_state`] and runs the
//! `Submit(Join)` steps it returns. A join submitted right behind the introduce can reach the mesh before the
//! introduce is applied there, and ircu3 refuses it ("not an own pseudo-user"); this happens on a real network just
//! after a service member's first `Ready`. A confirmed introduce is not enough either: confirmation says a peer
//! received the event, not that it applies. The live state shows the user as soon as RustWorld's own node applied
//! the introduce.
//!
//! # Link loss
//!
//! On `Lost` the actor calls [`PresenceRouter::on_lost`] and runs its `SetPseudo(None)` steps: every pseudo-user is
//! marked not introduced, but its session is kept, so the next `on_ready` applies the rule below.
//!
//! # Already-present pseudo-users
//!
//! `on_ready` does not re-introduce a pseudo-user whose session is still a user in the state (after a handover
//! restore, or on a re-`Ready`). Instead it returns a `Submit(Join)` for each configured channel the session is not a
//! member of, then `SetPseudo(Some)` so the host's own-pseudo is set again.
//!
//! The skip rule looks at the session only; the live nick is deliberately **not** compared with the config:
//!
//! - a changed `nick` in a module's config takes effect on module **reload** (unload quits the pseudo-user, load
//!   introduces a new one); `reload-config` does not change the nick;
//! - after a nick-collision retry the live nick is `<nick>_`, which is expected and must not trigger a re-introduce.
//!
//! # User modes
//!
//! `register` accepts pseudo `umodes` that are empty or `+` followed only by [`ALLOWED_UMODES`] (`i k d w g I o`).
//! `+o` for a pseudo-user is granted by the ircu3 service grant (`umodes`); whether ircu3 accepts it is decided by
//! ircu3 apply. RustWorld only passes it through.
//!
//! # Nick-collision contract
//!
//! An `Introduce` refusal counts as a nick collision when its reason contains the word "nick" (any case). The mesh
//! adapter (ircu3) must keep "nick" in its collision refusal reasons, or map them to a reason containing it;
//! otherwise a collision force-fails the module instead of retrying with `<nick>_`.

use std::collections::{BTreeMap, BTreeSet};

use ircu3_core::rules::casefold_rfc1459;
use rustworld_mesh::{
    Action, InboundMessage, InboundTarget, Outcome, PseudoSpec, ServerId, SessionId, State,
};

use crate::module::{ChannelJoin, Presence};

const TARGET: &str = "rustworld::presence";

/// User modes a pseudo-user may carry. `o` is passed through to ircu3: it is granted by the ircu3 service grant
/// (`umodes`), and ircu3 apply decides whether it is accepted.
pub const ALLOWED_UMODES: &[char] = &['i', 'k', 'd', 'w', 'g', 'I', 'o'];

/// Errors from [`PresenceRouter::register`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PresenceError {
    /// The instance already has a registered presence.
    #[error("instance \"{0}\" already has a registered presence")]
    AlreadyRegistered(String),
    /// A stealth name is already claimed by another instance.
    #[error("stealth name \"{name}\" of \"{instance}\" is already claimed by \"{owner}\"")]
    DuplicateStealth {
        /// The name, as written by the registering instance.
        name: String,
        /// The registering instance.
        instance: String,
        /// The instance that owns the name.
        owner: String,
    },
    /// The pseudo-user's `umodes` are not in the allow-list.
    #[error(
        "instance \"{instance}\": umodes \"{umodes}\" not allowed (only \"+\" followed by any of i k d w g I o)"
    )]
    InvalidUmodes {
        /// The instance.
        instance: String,
        /// The rejected mode string.
        umodes: String,
    },
}

/// A module's pseudo-user as configured (module config and manifest). The session is never chosen by the module.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PseudoConfig {
    /// Nickname.
    pub nick: String,
    /// Ident (username).
    pub ident: String,
    /// Hostname.
    pub host: String,
    /// Real name (gecos).
    pub realname: String,
    /// User modes, validated against [`ALLOWED_UMODES`].
    pub umodes: String,
    /// Channels joined after the introduction.
    pub channels: Vec<String>,
    /// How they are joined. A spec handed over without it (an older RustWorld) reads as the default.
    #[serde(default)]
    pub join: ChannelJoin,
}

/// Presence state of one pseudo module.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PseudoState {
    /// The pseudo-user's session (from `MeshCommand::NewSession`), once assigned.
    pub session: Option<SessionId>,
    /// The configuration it is introduced with. Informational in a snapshot: `restore` and `register` take the
    /// spec from the current config.
    pub spec: PseudoConfig,
    /// Whether the user of `session` was introduced: its `Introduce` was confirmed, or the user is in the state
    /// ([`PresenceRouter::on_state`]; ircu3 does not always confirm an introduce whose user does arrive).
    pub introduced: bool,
    /// Introduce attempts refused for a nick collision since the last success or `on_ready` (0 or 1).
    #[serde(default)]
    pub collisions: u8,
    /// The configured channels are still to be joined, once `session` is a user in the state.
    ///
    /// Set by `session_assigned` when there are channels to join, and cleared by [`PresenceRouter::on_state`]
    /// once the joins are submitted. Also cleared when the introduce is refused, on quit, on unregister (the
    /// state is dropped), when a restored session turns out to be a duplicate, and by `on_ready` when the
    /// session is already a user in the state (it submits the missing joins itself). It deliberately stays set
    /// across a timed-out introduce: the user may still land in the state later, and its channels are then
    /// joined as usual.
    #[serde(default)]
    pub joins_pending: bool,
    /// The user of `session` has been in the state since the session was assigned (or since the link came back).
    /// A pseudo-user that was seen and is then gone from the state while the link is up was killed (a KILL or a nick
    /// collision): [`PresenceRouter::on_state`] introduces it again. Not set by a confirmation alone, which can come
    /// before the user is in the state.
    #[serde(default)]
    pub seen: bool,
}

/// Pseudo table for handover: instance → pseudo state.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PresenceSnapshot {
    /// Instance → pseudo state.
    pub pseudos: BTreeMap<String, PseudoState>,
}

/// Result of [`PresenceRouter::route`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Routed {
    /// Messages to deliver, per instance, in order.
    pub deliveries: Vec<(String, InboundMessage)>,
    /// Actions the core submits at once (before the deliveries): `DirectedReply` for stealth messages.
    pub actions: Vec<Action>,
}

/// Which presence action an outcome belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PresenceAction {
    /// `Introduce` of this session.
    Introduce(SessionId),
    /// `BurstJoin` of this channel; refused, the channel is joined plainly (`Join`).
    BurstJoin(String),
    /// `Join` of this channel.
    Join(String),
}

/// One step for the actor to perform; see the module docs for how to drive them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PresenceStep {
    /// Get a session from the mesh (`MeshCommand::NewSession`), then call `session_assigned`.
    NeedSession(String),
    /// Submit `action` for `instance` as the core; report its outcome to `on_outcome` with `kind`.
    Submit {
        /// The pseudo module.
        instance: String,
        /// What the action is, for `on_outcome`.
        kind: PresenceAction,
        /// The action.
        action: Action,
    },
    /// `ModuleHost::set_pseudo(instance, session)`.
    SetPseudo(String, Option<SessionId>),
    /// Force-fail the module, with the reason.
    Failed(String, String),
}

/// Stealth and pseudo tables, and inbound message routing.
#[derive(Debug, Clone)]
pub struct PresenceRouter {
    /// This member's server id: a pseudo-user session is ours only if its user is owned by this server.
    member: ServerId,
    /// Every registered instance, whatever its presence kind.
    registered: BTreeSet<String>,
    /// Casefolded stealth name → instance.
    stealth: BTreeMap<String, String>,
    /// Pseudo session → instance.
    sessions: BTreeMap<SessionId, String>,
    /// Instance → pseudo state.
    pseudos: BTreeMap<String, PseudoState>,
    /// Restored pseudo states of instances not registered yet; taken over by `register`.
    restored: BTreeMap<String, PseudoState>,
}

/// Whether `umodes` is empty or `+` followed only by allowed letters.
fn umodes_allowed(umodes: &str) -> bool {
    match umodes.strip_prefix('+') {
        Some(rest) => rest.chars().all(|c| ALLOWED_UMODES.contains(&c)),
        None => umodes.is_empty(),
    }
}

/// The step that puts `session` into `channel` as configured: a burst join with the channel's own TS (`ts: None`),
/// op as `join` asks and its modes. [`PresenceRouter::on_outcome`] falls back to a plain `Join` if it is refused (no
/// `channel.burst` in the grant, or a network that predates burst joins).
fn burst_join(
    instance: &str,
    session: SessionId,
    channel: &str,
    join: &ChannelJoin,
) -> PresenceStep {
    PresenceStep::Submit {
        instance: instance.to_owned(),
        kind: PresenceAction::BurstJoin(channel.to_owned()),
        action: Action::BurstJoin {
            session,
            channel: channel.to_owned(),
            ts: None,
            modes: join.modes.clone(),
            args: Vec::new(),
            op: join.op,
            voice: false,
        },
    }
}

impl PresenceRouter {
    /// This member's server id.
    pub fn member(&self) -> ServerId {
        self.member
    }

    /// An empty router for the member with server id `member`.
    pub fn new(member: ServerId) -> PresenceRouter {
        PresenceRouter {
            member,
            registered: BTreeSet::new(),
            stealth: BTreeMap::new(),
            sessions: BTreeMap::new(),
            pseudos: BTreeMap::new(),
            restored: BTreeMap::new(),
        }
    }

    /// Registers a loaded module's presence (from its manifest, which is built from its config).
    ///
    /// Stealth names must not be claimed by another instance; pseudo `umodes` must pass the allow-list. On error
    /// nothing is registered.
    pub fn register(&mut self, instance: &str, presence: &Presence) -> Result<(), PresenceError> {
        if self.registered.contains(instance) {
            return Err(PresenceError::AlreadyRegistered(instance.to_owned()));
        }
        match presence {
            Presence::None => {}
            Presence::Stealth { names } => {
                for name in names {
                    if let Some(owner) = self.stealth.get(&casefold_rfc1459(name)) {
                        return Err(PresenceError::DuplicateStealth {
                            name: name.clone(),
                            instance: instance.to_owned(),
                            owner: owner.clone(),
                        });
                    }
                }
                for name in names {
                    self.stealth
                        .insert(casefold_rfc1459(name), instance.to_owned());
                }
            }
            Presence::Pseudo {
                nick,
                ident,
                host,
                realname,
                umodes,
                channels,
                join,
            } => {
                if !umodes_allowed(umodes) {
                    return Err(PresenceError::InvalidUmodes {
                        instance: instance.to_owned(),
                        umodes: umodes.clone(),
                    });
                }
                let spec = PseudoConfig {
                    nick: nick.clone(),
                    ident: ident.clone(),
                    host: host.clone(),
                    realname: realname.clone(),
                    umodes: umodes.clone(),
                    channels: channels.clone(),
                    join: join.clone(),
                };
                let state = match self.restored.remove(instance) {
                    Some(old) => PseudoState { spec, ..old },
                    None => PseudoState {
                        session: None,
                        spec,
                        introduced: false,
                        collisions: 0,
                        joins_pending: false,
                        seen: false,
                    },
                };
                if let Some(s) = state.session {
                    self.sessions.insert(s, instance.to_owned());
                }
                self.pseudos.insert(instance.to_owned(), state);
            }
        }
        self.registered.insert(instance.to_owned());
        Ok(())
    }

    /// Drops every presence entry of the instance (on `HostEffect::Unloaded`).
    pub fn unregister(&mut self, instance: &str) {
        self.registered.remove(instance);
        self.stealth.retain(|_, i| i != instance);
        if let Some(state) = self.pseudos.remove(instance)
            && let Some(s) = state.session
        {
            self.sessions.remove(&s);
        }
    }

    /// The instance's pseudo-user session, if assigned.
    pub fn pseudo_session(&self, instance: &str) -> Option<SessionId> {
        self.pseudos.get(instance).and_then(|p| p.session)
    }

    /// Routes an inbound message to the pseudo-users' modules only (no pool users): [`Self::route_with_pool`] with no
    /// pool.
    pub fn route(
        &self,
        msg: InboundMessage,
        state: &State,
        wants_messages: impl Fn(&str) -> bool,
    ) -> Routed {
        self.route_with_pool(msg, state, wants_messages, |_| Vec::new())
    }

    /// Routes an inbound message. `wants_messages(instance)` says whether the instance's subscription includes
    /// `EventKind::Message`; `pool_owners(sessions)` names the module each of `sessions` is a landed pool user of.
    ///
    /// - To a module's pseudo-user: that module, whatever its subscription.
    /// - To a pool user: the module it belongs to, if it subscribes to messages.
    /// - To a channel: every module that subscribes to messages and has its pseudo-user or a pool user on the
    ///   channel, once.
    /// - To a stealth name: its module; `actions` holds the `DirectedReply` (submit it before delivering).
    ///
    /// Each delivery's [`InboundMessage::seen_by`] lists the module's own users the message reached.
    pub fn route_with_pool(
        &self,
        msg: InboundMessage,
        state: &State,
        wants_messages: impl Fn(&str) -> bool,
        pool_owners: impl Fn(&[SessionId]) -> Vec<(SessionId, String)>,
    ) -> Routed {
        let mut routed = Routed::default();
        let deliver = |routed: &mut Routed,
                       instance: String,
                       seen_by: Vec<SessionId>,
                       msg: &InboundMessage| {
            let mut msg = msg.clone();
            msg.seen_by = seen_by;
            routed.deliveries.push((instance, msg));
        };
        match &msg.target {
            InboundTarget::Pseudo(s) => match self.sessions.get(s) {
                Some(instance) => deliver(&mut routed, instance.clone(), vec![*s], &msg),
                None => match pool_owners(&[*s]).pop() {
                    Some((_, instance)) if wants_messages(&instance) => {
                        deliver(&mut routed, instance, vec![*s], &msg);
                    }
                    Some(_) => {}
                    None => {
                        tracing::debug!(target: TARGET, session = %s.0, "message to unknown pseudo-user dropped");
                    }
                },
            },
            InboundTarget::Stealth(name) => {
                let owner = self.stealth.get(&casefold_rfc1459(name)).cloned();
                routed.actions.push(Action::DirectedReply {
                    message: msg.id,
                    known: owner.is_some(),
                });
                if let Some(instance) = owner {
                    deliver(&mut routed, instance, Vec::new(), &msg);
                }
            }
            InboundTarget::Channel(c) => {
                let Some(channel) = state.channels.get(&casefold_rfc1459(c)) else {
                    return routed;
                };
                let mut seen: BTreeMap<String, Vec<SessionId>> = BTreeMap::new();
                for (instance, p) in &self.pseudos {
                    if let Some(s) = p.session.filter(|s| channel.members.contains_key(s)) {
                        seen.entry(instance.clone()).or_default().push(s);
                    }
                }
                let members: Vec<SessionId> = channel
                    .members
                    .keys()
                    .copied()
                    .filter(|s| !self.sessions.contains_key(s))
                    .collect();
                for (session, instance) in pool_owners(&members) {
                    seen.entry(instance).or_default().push(session);
                }
                for (instance, mut sessions) in seen {
                    if wants_messages(&instance) {
                        sessions.sort_unstable();
                        deliver(&mut routed, instance, sessions, &msg);
                    }
                }
            }
        }
        routed
    }

    /// On `Ready` (first state after link, or after `Resync`), before modules receive `Ready`: one
    /// `NeedSession` per pseudo module whose session is unset or not a user in `state`.
    ///
    /// A pseudo module whose session is a user in `state` owned by this member is not re-introduced: it is marked
    /// introduced and gets a `Submit(Join)` per configured channel it is not a member of, then
    /// `SetPseudo(Some(session))`. A session whose user is owned by another server (a stale or forged handover blob)
    /// is not ours: it is forgotten with a WARN and the pseudo-user is introduced afresh.
    pub fn on_ready(&mut self, state: &State) -> Vec<PresenceStep> {
        let mut steps = Vec::new();
        for (instance, p) in &mut self.pseudos {
            if let Some(session) = p.session
                && let Some(user) = state.users.get(&session)
                && user.owner.server != self.member
            {
                tracing::warn!(
                    target: TARGET,
                    instance = %instance,
                    session = %session.0,
                    owner = user.owner.server.0,
                    "pseudo-user session of {instance} is owned by another server; introducing a new one"
                );
                p.session = None;
                self.sessions.remove(&session);
            }
            // Session-only skip rule: the live nick is deliberately not compared with `spec.nick` (a config nick
            // change applies on module reload; after a collision retry the live nick is `<nick>_`). See module docs.
            if let Some(session) = p.session.filter(|s| state.users.contains_key(s)) {
                p.introduced = true;
                p.seen = true;
                p.joins_pending = false;
                for channel in &p.spec.channels {
                    let member = state
                        .channels
                        .get(&casefold_rfc1459(channel))
                        .is_some_and(|c| c.members.contains_key(&session));
                    if !member {
                        steps.push(burst_join(instance, session, channel, &p.spec.join));
                    }
                }
                steps.push(PresenceStep::SetPseudo(instance.clone(), Some(session)));
                continue;
            }
            p.collisions = 0;
            p.introduced = false;
            p.seen = false;
            steps.push(PresenceStep::NeedSession(instance.clone()));
        }
        steps
    }

    /// The mesh assigned `session` to the instance's pseudo-user: records it and returns `Submit(Introduce)`, then
    /// `SetPseudo(Some(session))`. The channels are joined later, by [`Self::on_state`]. Empty if the instance is no
    /// longer a registered pseudo module.
    pub fn session_assigned(&mut self, instance: &str, session: SessionId) -> Vec<PresenceStep> {
        let Some(p) = self.pseudos.get_mut(instance) else {
            return Vec::new();
        };
        if let Some(old) = p.session.replace(session) {
            self.sessions.remove(&old);
        }
        p.introduced = false;
        p.seen = false;
        p.joins_pending = !p.spec.channels.is_empty();
        self.sessions.insert(session, instance.to_owned());

        let nick = if p.collisions == 0 {
            p.spec.nick.clone()
        } else {
            format!("{}_", p.spec.nick)
        };
        let mut steps = vec![PresenceStep::Submit {
            instance: instance.to_owned(),
            kind: PresenceAction::Introduce(session),
            action: Action::Introduce(PseudoSpec {
                tls: true,
                session,
                nick,
                ident: p.spec.ident.clone(),
                host: p.spec.host.clone(),
                realname: p.spec.realname.clone(),
                umodes: p.spec.umodes.clone(),
                ip: None,
                account: None,
            }),
        }];
        steps.push(PresenceStep::SetPseudo(instance.to_owned(), Some(session)));
        steps
    }

    /// The outcome of a presence action.
    ///
    /// - `Introduce` confirmed: marks the pseudo-user introduced.
    /// - `Introduce` refused for a nick collision (reason contains "nick", any case), first time: forgets the
    ///   session and returns `SetPseudo(None)` then `NeedSession` (the next introduce uses `<nick>_`).
    /// - Any other `Introduce` refusal: forgets the session and returns `SetPseudo(None)` then `Failed`.
    /// - `Introduce` timed out, or any `Join` outcome: logged; the state is the truth. A time-out is a WARN only while
    ///   the user has not shown up in the state either.
    ///
    /// Outcomes for a session that is no longer the instance's (stale) are ignored.
    pub fn on_outcome(
        &mut self,
        instance: &str,
        kind: &PresenceAction,
        outcome: &Outcome,
    ) -> Vec<PresenceStep> {
        let Some(p) = self.pseudos.get_mut(instance) else {
            return Vec::new();
        };
        let session = match kind {
            PresenceAction::BurstJoin(channel) => {
                return match (outcome, p.session) {
                    (Outcome::Refused(reason), Some(session)) => {
                        tracing::info!(target: TARGET, instance, channel = %channel, %reason, "pseudo-user burst join refused; joining plainly");
                        vec![PresenceStep::Submit {
                            instance: instance.to_owned(),
                            kind: PresenceAction::Join(channel.clone()),
                            action: Action::Join {
                                session,
                                channel: channel.clone(),
                            },
                        }]
                    }
                    (Outcome::Refused(_), None) => Vec::new(),
                    (Outcome::Confirmed, _) => Vec::new(),
                    (Outcome::TimedOut, _) => {
                        tracing::warn!(target: TARGET, instance, channel = %channel, "pseudo-user burst join not confirmed");
                        Vec::new()
                    }
                };
            }
            PresenceAction::Join(channel) => {
                if !matches!(outcome, Outcome::Confirmed) {
                    tracing::warn!(target: TARGET, instance, channel = %channel, ?outcome, "pseudo-user join not confirmed");
                }
                return Vec::new();
            }
            PresenceAction::Introduce(session) => *session,
        };
        if p.session != Some(session) {
            tracing::debug!(target: TARGET, instance, session = %session.0, "stale introduce outcome ignored");
            return Vec::new();
        }
        match outcome {
            Outcome::Confirmed => {
                p.introduced = true;
                p.collisions = 0;
                Vec::new()
            }
            Outcome::TimedOut => {
                if p.introduced {
                    tracing::debug!(target: TARGET, instance, session = %session.0, "pseudo-user introduce not confirmed; the user is in the state");
                } else {
                    tracing::warn!(target: TARGET, instance, session = %session.0, "pseudo-user introduce timed out");
                }
                Vec::new()
            }
            Outcome::Refused(reason) => {
                p.session = None;
                p.introduced = false;
                p.seen = false;
                p.joins_pending = false;
                self.sessions.remove(&session);
                let collision = reason.to_lowercase().contains("nick");
                let unset = PresenceStep::SetPseudo(instance.to_owned(), None);
                if collision && p.collisions == 0 {
                    p.collisions = 1;
                    tracing::warn!(target: TARGET, instance, %reason, "pseudo-user nick collision; retrying with {}_", p.spec.nick);
                    vec![unset, PresenceStep::NeedSession(instance.to_owned())]
                } else {
                    vec![
                        unset,
                        PresenceStep::Failed(
                            instance.to_owned(),
                            format!("pseudo-user introduce refused: {reason}"),
                        ),
                    ]
                }
            }
        }
    }

    /// The instance's pseudo-user quit (`HostEffect::QuitPseudo`): forgets its session.
    pub fn on_quit(&mut self, instance: &str) {
        if let Some(p) = self.pseudos.get_mut(instance)
            && let Some(s) = p.session.take()
        {
            p.introduced = false;
            p.seen = false;
            p.joins_pending = false;
            self.sessions.remove(&s);
        }
    }

    /// A new state, while the link is up:
    ///
    /// - marks introduced (and seen) every pseudo-user whose session is now a user in `state`;
    /// - returns a `Submit(Join)` for each configured channel of every pseudo-user with joins pending whose session is
    ///   now a user in `state` and not yet a member of the channel; the joins are then no longer pending;
    /// - a pseudo-user that was seen and is no longer a user in `state` was killed (a KILL, or a nick collision lost
    ///   to an older user): its session is forgotten and it is introduced again, as ircu2 services do. Returns
    ///   `SetPseudo(None)` then `NeedSession`; the nick rule is the usual one, so a nick still held by the winner of
    ///   a collision is refused and retried as `<nick>_`.
    pub fn on_state(&mut self, state: &State) -> Vec<PresenceStep> {
        // Called after every stored state: skip the walk when nothing is pending or watched. An empty `Vec` does not
        // allocate.
        if !self.pseudos.values().any(|p| {
            p.joins_pending
                || (!p.seen && p.session.is_some())
                || p.session.is_some_and(|s| !state.users.contains_key(&s))
        }) {
            return Vec::new();
        }
        let mut steps = Vec::new();
        for (instance, p) in &mut self.pseudos {
            let present = p.session.is_some_and(|s| state.users.contains_key(&s));
            if p.seen && !present {
                if let Some(old) = p.session.take() {
                    self.sessions.remove(&old);
                    tracing::warn!(
                        target: TARGET,
                        instance = %instance,
                        session = %old.0,
                        "pseudo-user of {instance} is gone from the network (killed or collided); introducing it again"
                    );
                }
                p.introduced = false;
                p.seen = false;
                p.joins_pending = false;
                p.collisions = 0;
                steps.push(PresenceStep::SetPseudo(instance.clone(), None));
                steps.push(PresenceStep::NeedSession(instance.clone()));
                continue;
            }
            // The state is the truth: a user that arrived is introduced, whether or not its introduce was confirmed.
            if present {
                if !p.introduced {
                    p.collisions = 0;
                }
                p.introduced = true;
                p.seen = true;
            }
            // The trigger is the session being a user in the state, not `introduced`: a confirmation says a peer has
            // the event, not that it applied, and an introduce whose confirmation comes after the outcome deadline
            // reports a time-out though its user arrives. The state is the truth.
            let Some(session) = p.session.filter(|_| p.joins_pending && present) else {
                continue;
            };
            p.joins_pending = false;
            for channel in &p.spec.channels {
                let member = state
                    .channels
                    .get(&casefold_rfc1459(channel))
                    .is_some_and(|c| c.members.contains_key(&session));
                if !member {
                    steps.push(burst_join(instance, session, channel, &p.spec.join));
                }
            }
        }
        steps
    }

    /// The mesh link was lost: marks every pseudo-user not introduced but keeps its session, so the session-in-state
    /// rule of the next [`Self::on_ready`] decides whether it is re-introduced. Returns `SetPseudo(None)` for every
    /// pseudo module that had a session, so no module sees an own pseudo-user while the link is down.
    pub fn on_lost(&mut self) -> Vec<PresenceStep> {
        let mut steps = Vec::new();
        for (instance, p) in &mut self.pseudos {
            p.introduced = false;
            p.seen = false;
            if p.session.is_some() {
                steps.push(PresenceStep::SetPseudo(instance.clone(), None));
            }
        }
        steps
    }

    /// How many pseudo-users of the table are on their way and not a user in `state`: every registered one without a
    /// session yet (it is to be introduced) or whose session is not in `state`, and every restored one of an instance
    /// not registered (as [`Self::snapshot`] has it) that was given a session not in `state`. Counts in place, without
    /// copying the table.
    pub fn sessions_not_in(&self, state: &State) -> usize {
        let restored = self
            .restored
            .iter()
            .filter(|(instance, _)| !self.pseudos.contains_key(*instance))
            .filter(|(_, p)| p.session.is_some_and(|s| !state.users.contains_key(&s)))
            .count();
        let registered = self
            .pseudos
            .values()
            .filter(|p| p.session.is_none_or(|s| !state.users.contains_key(&s)))
            .count();
        registered + restored
    }

    /// The pseudo table, for the handover blob.
    pub fn snapshot(&self) -> PresenceSnapshot {
        let mut pseudos = self.restored.clone();
        pseudos.extend(self.pseudos.clone());
        PresenceSnapshot { pseudos }
    }

    /// Restores a pseudo table from the handover blob. A registered instance takes the saved session, `introduced`
    /// and collision count, keeping its current config; an instance not registered yet takes them when it
    /// registers. Stealth names are not part of the snapshot: they come from `register`.
    ///
    /// A session already held by another instance (registered, or restored earlier in instance order) is a
    /// duplicate: the first holder keeps it, the later one is restored without a session (it is introduced afresh)
    /// and a WARN is logged.
    pub fn restore(&mut self, snapshot: PresenceSnapshot) {
        for (instance, mut saved) in snapshot.pseudos {
            if let Some(s) = saved.session {
                let holder = self
                    .sessions
                    .get(&s)
                    .filter(|i| **i != instance)
                    .or_else(|| {
                        self.restored
                            .iter()
                            .find(|(i, p)| **i != instance && p.session == Some(s))
                            .map(|(i, _)| i)
                    });
                if let Some(holder) = holder {
                    tracing::warn!(
                        target: TARGET,
                        instance = %instance,
                        session = %s.0,
                        "handover: pseudo-user session of {instance} already belongs to {holder}; not restored"
                    );
                    saved.session = None;
                    saved.introduced = false;
                    saved.joins_pending = false;
                }
            }
            match self.pseudos.get_mut(&instance) {
                Some(p) => {
                    if let Some(old) = p.session.take() {
                        self.sessions.remove(&old);
                    }
                    p.session = saved.session;
                    p.introduced = saved.introduced;
                    p.collisions = saved.collisions;
                    p.joins_pending = saved.joins_pending;
                    if let Some(s) = saved.session {
                        self.sessions.insert(s, instance);
                    }
                }
                None => {
                    self.restored.insert(instance, saved);
                }
            }
        }
    }

    /// Takes the restored pseudo states no instance took over (see [`Self::restore`]) out of the table and returns
    /// those with a session, in instance order: their module is not in the config, failed to load, or registered
    /// without a pseudo-user. The caller quits them. Called once every module is loaded after a restore.
    pub fn take_orphans(&mut self) -> Vec<(String, SessionId)> {
        std::mem::take(&mut self.restored)
            .into_iter()
            .filter_map(|(instance, p)| p.session.map(|s| (instance, s)))
            .collect()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use rustworld_mesh::testkit::{DEFAULT_OWNER, StateBuilder, sid};
    use rustworld_mesh::{MessageId, MsgKind, ServerId};

    /// This member's id: the owner of every user `StateBuilder::user` builds.
    const ME: ServerId = DEFAULT_OWNER.server;

    fn msg(id: u64, target: InboundTarget) -> InboundMessage {
        InboundMessage {
            id: MessageId(id),
            from: sid(1000),
            from_nick: "alice".into(),
            from_account: None,
            secure: matches!(target, InboundTarget::Stealth(_)),
            target,
            kind: MsgKind::Privmsg,
            text: "hi".into(),
            seen_by: Vec::new(),
        }
    }

    fn stealth(names: &[&str]) -> Presence {
        Presence::Stealth {
            names: names.iter().map(|n| (*n).to_owned()).collect(),
        }
    }

    fn pseudo(nick: &str, umodes: &str, channels: &[&str]) -> Presence {
        Presence::Pseudo {
            nick: nick.into(),
            ident: "svc".into(),
            host: "services.example".into(),
            realname: "Service".into(),
            umodes: umodes.into(),
            channels: channels.iter().map(|c| (*c).to_owned()).collect(),
            join: Default::default(),
        }
    }

    fn all(_: &str) -> bool {
        true
    }

    fn empty() -> State {
        StateBuilder::new().build()
    }

    /// Runs `on_ready`, assigning sessions `first`, `first + 1`, … to each `NeedSession`.
    fn ready(p: &mut PresenceRouter, state: &State, first: u128) -> Vec<PresenceStep> {
        let mut out = Vec::new();
        let mut next = first;
        for step in p.on_ready(state) {
            if let PresenceStep::NeedSession(i) = &step {
                out.extend(p.session_assigned(i, sid(next)));
                next += 1;
            }
            out.push(step);
        }
        out
    }

    fn introduce_nick(steps: &[PresenceStep]) -> Vec<(String, SessionId)> {
        steps
            .iter()
            .filter_map(|s| match s {
                PresenceStep::Submit {
                    action: Action::Introduce(spec),
                    ..
                } => Some((spec.nick.clone(), spec.session)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn stealth_routing_is_case_insensitive() {
        let mut p = PresenceRouter::new(ME);
        p.register("dbg", &stealth(&["debug", "[x]"])).unwrap();
        for (i, name) in ["DeBuG", "debug", "{x}", "[X]"].into_iter().enumerate() {
            let m = msg(i as u64, InboundTarget::Stealth(name.into()));
            let r = p.route(m.clone(), &empty(), all);
            assert_eq!(r.deliveries, vec![("dbg".to_owned(), m)], "{name}");
        }
    }

    #[test]
    fn unknown_stealth_replies_not_known_without_delivery() {
        let mut p = PresenceRouter::new(ME);
        p.register("dbg", &stealth(&["debug"])).unwrap();
        let r = p.route(
            msg(7, InboundTarget::Stealth("nobody".into())),
            &empty(),
            all,
        );
        assert_eq!(
            r.actions,
            vec![Action::DirectedReply {
                message: MessageId(7),
                known: false
            }]
        );
        assert!(r.deliveries.is_empty());
    }

    #[test]
    fn known_stealth_replies_known_before_delivery() {
        let mut p = PresenceRouter::new(ME);
        p.register("dbg", &stealth(&["debug"])).unwrap();
        let m = msg(8, InboundTarget::Stealth("Debug".into()));
        let r = p.route(m.clone(), &empty(), all);
        // Actions are submitted before deliveries are made.
        assert_eq!(
            r.actions,
            vec![Action::DirectedReply {
                message: MessageId(8),
                known: true
            }]
        );
        assert_eq!(r.deliveries, vec![("dbg".to_owned(), m)]);
    }

    /// `m` as delivered to a module whose users `sessions` it reached.
    fn seen(mut m: InboundMessage, sessions: &[u128]) -> InboundMessage {
        m.seen_by = sessions.iter().map(|s| sid(*s)).collect();
        m
    }

    /// A message to a pool user goes to its module, if that subscribes to messages; a channel message goes once to
    /// every module with its pseudo-user or a pool user on the channel, naming them.
    #[test]
    fn pool_users_receive_their_messages_through_their_module() {
        let mut p = PresenceRouter::new(ME);
        p.register("spy", &pseudo("Spy", "+i", &[])).unwrap();
        p.register("other", &pseudo("Other", "+i", &[])).unwrap();
        ready(&mut p, &empty(), 10); // other=10, spy=11
        let state = StateBuilder::new()
            .user(10, "Other", "svc", "h", "0")
            .user(11, "Spy", "svc", "h", "0")
            .user(20, "clone1", "c", "h", "0")
            .user(21, "clone2", "c", "h", "0")
            .user(30, "alice", "a", "h", "0")
            .member("#watched", 20, false, false)
            .member("#watched", 21, false, false)
            .member("#watched", 30, false, false)
            .member("#watched", 10, false, false)
            .build();
        let owners = |sessions: &[SessionId]| {
            sessions
                .iter()
                .filter(|s| [sid(20), sid(21)].contains(s))
                .map(|s| (*s, "spy".to_owned()))
                .collect::<Vec<_>>()
        };
        let m = msg(1, InboundTarget::Channel("#watched".into()));
        let r = p.route_with_pool(m.clone(), &state, all, owners);
        assert_eq!(
            r.deliveries,
            vec![
                ("other".to_owned(), seen(m.clone(), &[10])),
                ("spy".to_owned(), seen(m.clone(), &[20, 21]))
            ]
        );
        // Without the Message subscription, nothing for the pool users' module.
        let r = p.route_with_pool(m, &state, |i| i != "spy", owners);
        assert_eq!(r.deliveries.len(), 1);
        // A private message to a pool user.
        let m = msg(2, InboundTarget::Pseudo(sid(21)));
        let r = p.route_with_pool(m.clone(), &state, all, owners);
        assert_eq!(
            r.deliveries,
            vec![("spy".to_owned(), seen(m.clone(), &[21]))]
        );
        assert!(
            p.route_with_pool(m, &state, |i| i != "spy", owners)
                .deliveries
                .is_empty()
        );
        // Without a pool, a message to a session that is no pseudo-user is dropped.
        assert!(
            p.route(msg(3, InboundTarget::Pseudo(sid(21))), &state, all)
                .deliveries
                .is_empty()
        );
    }

    #[test]
    fn pseudo_routing_reaches_owner_and_drops_unknown() {
        let mut p = PresenceRouter::new(ME);
        p.register("chan", &pseudo("ChanServ", "+ik", &[])).unwrap();
        ready(&mut p, &empty(), 50);
        let m = msg(1, InboundTarget::Pseudo(sid(50)));
        let r = p.route(m.clone(), &empty(), all);
        assert_eq!(r.deliveries, vec![("chan".to_owned(), seen(m, &[50]))]);
        assert!(r.actions.is_empty());

        let r = p.route(msg(2, InboundTarget::Pseudo(sid(51))), &empty(), all);
        assert_eq!(r, Routed::default());
    }

    #[test]
    fn channel_message_fans_out_to_members_that_want_messages() {
        let mut p = PresenceRouter::new(ME);
        p.register("a", &pseudo("A", "+i", &["#rw"])).unwrap();
        p.register("b", &pseudo("B", "+i", &["#rw"])).unwrap();
        p.register("c", &pseudo("C", "+i", &["#other"])).unwrap();
        p.register("d", &pseudo("D", "+i", &["#rw"])).unwrap();
        ready(&mut p, &empty(), 10); // a=10, b=11, c=12, d=13
        let state = StateBuilder::new()
            .user(10, "A", "svc", "h", "0")
            .user(11, "B", "svc", "h", "0")
            .user(12, "C", "svc", "h", "0")
            .user(13, "D", "svc", "h", "0")
            .member("#RW", 10, false, false)
            .member("#RW", 11, false, false)
            .member("#rw", 13, false, false)
            .member("#other", 12, false, false)
            .build();
        let m = msg(1, InboundTarget::Channel("#rw".into()));
        let r = p.route(m.clone(), &state, |i| i != "b");
        assert_eq!(
            r.deliveries,
            vec![
                ("a".to_owned(), seen(m.clone(), &[10])),
                ("d".to_owned(), seen(m, &[13]))
            ]
        );
        assert!(r.actions.is_empty());

        let r = p.route(msg(2, InboundTarget::Channel("#none".into())), &state, all);
        assert!(r.deliveries.is_empty());
    }

    #[test]
    fn on_ready_introduces_only_missing_pseudos() {
        let mut p = PresenceRouter::new(ME);
        p.register("live", &pseudo("Live", "+i", &[])).unwrap();
        p.register("stale", &pseudo("Stale", "+i", &[])).unwrap();
        p.register("fresh", &pseudo("Fresh", "+i", &[])).unwrap();
        p.register("dbg", &stealth(&["debug"])).unwrap();
        p.session_assigned("live", sid(1));
        p.session_assigned("stale", sid(2));
        let state = StateBuilder::new().user(1, "Live", "svc", "h", "0").build();

        let steps = p.on_ready(&state);
        assert_eq!(
            steps,
            vec![
                PresenceStep::NeedSession("fresh".into()),
                PresenceStep::SetPseudo("live".into(), Some(sid(1))),
                PresenceStep::NeedSession("stale".into()),
            ]
        );
        // The stale pseudo gets a new session.
        let s = p.session_assigned("stale", sid(9));
        assert_eq!(introduce_nick(&s), vec![("Stale".to_owned(), sid(9))]);
        assert_eq!(p.pseudo_session("stale"), Some(sid(9)));
        let r = p.route(msg(1, InboundTarget::Pseudo(sid(2))), &state, all);
        assert!(r.deliveries.is_empty(), "old session no longer routes");
        assert_eq!(p.pseudo_session("live"), Some(sid(1)));
    }

    #[test]
    fn session_assigned_introduces_then_sets_pseudo_without_joining() {
        let mut p = PresenceRouter::new(ME);
        p.register("x", &pseudo("X", "+ik", &["#a", "#b"])).unwrap();
        assert_eq!(
            p.on_ready(&empty()),
            vec![PresenceStep::NeedSession("x".into())]
        );
        let steps = p.session_assigned("x", sid(5));
        assert_eq!(
            steps,
            vec![
                PresenceStep::Submit {
                    instance: "x".into(),
                    kind: PresenceAction::Introduce(sid(5)),
                    action: Action::Introduce(PseudoSpec {
                        tls: true,
                        session: sid(5),
                        nick: "X".into(),
                        ident: "svc".into(),
                        host: "services.example".into(),
                        realname: "Service".into(),
                        umodes: "+ik".into(),
                        ip: None,
                        account: None,
                    }),
                },
                PresenceStep::SetPseudo("x".into(), Some(sid(5))),
            ]
        );
        assert!(p.session_assigned("unknown", sid(6)).is_empty());
    }

    /// Channels are joined once the introduced pseudo-user is a user in the state, never before: a join
    /// submitted before the introduce is applied is refused by the mesh ("not an own pseudo-user").
    #[test]
    fn joins_wait_for_the_pseudo_user_in_the_state() {
        let mut p = PresenceRouter::new(ME);
        p.register("x", &pseudo("X", "+ik", &["#a", "#b"])).unwrap();
        p.on_ready(&empty());
        p.session_assigned("x", sid(5));
        // Not in the state yet (even after a confirmed introduce): no join.
        assert!(
            p.on_outcome("x", &PresenceAction::Introduce(sid(5)), &Outcome::Confirmed)
                .is_empty()
        );
        assert!(p.on_state(&empty()).is_empty());
        // In the state, already on #a: joins #b only, once.
        let state = StateBuilder::new()
            .user(5, "X", "svc", "services.example", "127.0.0.1")
            .channel("#a")
            .member("#a", 5, false, false)
            .build();
        assert_eq!(
            p.on_state(&state),
            vec![PresenceStep::Submit {
                instance: "x".into(),
                kind: PresenceAction::BurstJoin("#b".into()),
                action: burst(sid(5), "#b"),
            }]
        );
        assert!(p.on_state(&state).is_empty());
        // A refused introduce drops the pending joins with the session.
        let mut p = PresenceRouter::new(ME);
        p.register("y", &pseudo("Y", "+i", &["#a"])).unwrap();
        p.on_ready(&empty());
        p.session_assigned("y", sid(6));
        p.on_outcome(
            "y",
            &PresenceAction::Introduce(sid(6)),
            &Outcome::Refused("bad".into()),
        );
        let state = StateBuilder::new()
            .user(6, "Y", "svc", "services.example", "127.0.0.1")
            .build();
        assert!(p.on_state(&state).is_empty());
    }

    #[test]
    fn nick_collision_retries_with_underscore_then_fails() {
        let mut p = PresenceRouter::new(ME);
        p.register("x", &pseudo("X", "+i", &[])).unwrap();
        let steps = ready(&mut p, &empty(), 1);
        assert_eq!(introduce_nick(&steps), vec![("X".to_owned(), sid(1))]);

        let refused = Outcome::Refused("Nick collision".into());
        let retry = p.on_outcome("x", &PresenceAction::Introduce(sid(1)), &refused);
        assert_eq!(
            retry,
            vec![
                PresenceStep::SetPseudo("x".into(), None),
                PresenceStep::NeedSession("x".into()),
            ]
        );
        assert_eq!(p.pseudo_session("x"), None);
        let steps = p.session_assigned("x", sid(2));
        assert_eq!(introduce_nick(&steps), vec![("X_".to_owned(), sid(2))]);

        let failed = p.on_outcome("x", &PresenceAction::Introduce(sid(2)), &refused);
        assert_eq!(
            failed,
            vec![
                PresenceStep::SetPseudo("x".into(), None),
                PresenceStep::Failed(
                    "x".into(),
                    "pseudo-user introduce refused: Nick collision".into()
                ),
            ]
        );
    }

    #[test]
    fn introduce_confirmed_marks_introduced_and_stale_outcomes_are_ignored() {
        let mut p = PresenceRouter::new(ME);
        p.register("x", &pseudo("X", "+i", &["#a"])).unwrap();
        ready(&mut p, &empty(), 1);
        let refused = Outcome::Refused("nick in use".into());
        assert!(
            p.on_outcome("x", &PresenceAction::Introduce(sid(99)), &refused)
                .is_empty()
        );
        assert!(
            p.on_outcome("x", &PresenceAction::Join("#a".into()), &refused)
                .is_empty()
        );
        assert!(
            p.on_outcome("x", &PresenceAction::Introduce(sid(1)), &Outcome::Confirmed)
                .is_empty()
        );
        assert!(p.snapshot().pseudos["x"].introduced);
    }

    #[test]
    fn other_introduce_refusal_fails_at_once() {
        let mut p = PresenceRouter::new(ME);
        p.register("x", &pseudo("X", "+i", &[])).unwrap();
        ready(&mut p, &empty(), 1);
        let steps = p.on_outcome(
            "x",
            &PresenceAction::Introduce(sid(1)),
            &Outcome::Refused("no scope".into()),
        );
        assert!(matches!(steps.last(), Some(PresenceStep::Failed(i, _)) if i == "x"));
    }

    #[test]
    fn umodes_allow_list_is_enforced_at_register() {
        let mut p = PresenceRouter::new(ME);
        for bad in ["-i", "i", "o", "+i-k", "+x"] {
            let err = p.register("x", &pseudo("X", bad, &[])).unwrap_err();
            assert_eq!(
                err,
                PresenceError::InvalidUmodes {
                    instance: "x".into(),
                    umodes: bad.into()
                }
            );
            assert!(err.to_string().contains("not allowed"));
        }
        for (i, good) in ["", "+", "+i", "+o", "+io", "+ikdwgIo"]
            .into_iter()
            .enumerate()
        {
            let instance = format!("m{i}");
            p.register(&instance, &pseudo(&instance, good, &[]))
                .unwrap();
        }
    }

    #[test]
    fn duplicate_stealth_claim_is_an_error() {
        let mut p = PresenceRouter::new(ME);
        p.register("a", &stealth(&["debug"])).unwrap();
        let err = p.register("b", &stealth(&["other", "DEBUG"])).unwrap_err();
        assert_eq!(
            err,
            PresenceError::DuplicateStealth {
                name: "DEBUG".into(),
                instance: "b".into(),
                owner: "a".into()
            }
        );
        // Nothing of "b" was registered.
        let r = p.route(
            msg(1, InboundTarget::Stealth("other".into())),
            &empty(),
            all,
        );
        assert!(r.deliveries.is_empty());
        assert_eq!(
            p.register("a", &stealth(&["more"])),
            Err(PresenceError::AlreadyRegistered("a".into()))
        );
        // After unregister the name is free again.
        p.unregister("a");
        p.register("b", &stealth(&["debug"])).unwrap();
    }

    #[test]
    fn unregister_and_quit_forget_sessions() {
        let mut p = PresenceRouter::new(ME);
        p.register("x", &pseudo("X", "+i", &[])).unwrap();
        p.register("y", &pseudo("Y", "+i", &[])).unwrap();
        ready(&mut p, &empty(), 1); // x=1, y=2
        p.on_quit("x");
        assert_eq!(p.pseudo_session("x"), None);
        assert!(
            p.route(msg(1, InboundTarget::Pseudo(sid(1))), &empty(), all)
                .deliveries
                .is_empty()
        );
        p.unregister("y");
        assert!(
            p.route(msg(2, InboundTarget::Pseudo(sid(2))), &empty(), all)
                .deliveries
                .is_empty()
        );
        assert!(!p.snapshot().pseudos.contains_key("y"));
    }

    #[test]
    fn snapshot_restore_round_trip() {
        let mut p = PresenceRouter::new(ME);
        p.register("x", &pseudo("X", "+ik", &["#a"])).unwrap();
        p.register("dbg", &stealth(&["debug"])).unwrap();
        ready(&mut p, &empty(), 42);
        p.on_outcome(
            "x",
            &PresenceAction::Introduce(sid(42)),
            &Outcome::Confirmed,
        );
        let snap = p.snapshot();
        let json = serde_json::to_string(&snap).unwrap();
        let back: PresenceSnapshot = serde_json::from_str(&json).unwrap();
        assert_eq!(back, snap);

        // Restore before the modules register (hot upgrade): the session is taken over at register.
        let mut q = PresenceRouter::new(ME);
        q.restore(back.clone());
        q.register("x", &pseudo("X", "+ik", &["#a"])).unwrap();
        q.register("dbg", &stealth(&["debug"])).unwrap();
        assert_eq!(q.snapshot(), snap);
        let state = StateBuilder::new()
            .user(42, "X", "svc", "h", "0")
            .member("#a", 42, false, false)
            .build();
        assert_eq!(
            q.on_ready(&state),
            vec![PresenceStep::SetPseudo("x".into(), Some(sid(42)))]
        );
        let m = msg(1, InboundTarget::Pseudo(sid(42)));
        assert_eq!(
            q.route(m.clone(), &state, all).deliveries,
            vec![("x".to_owned(), seen(m, &[42]))]
        );

        // Restore after registering works too.
        let mut r = PresenceRouter::new(ME);
        r.register("x", &pseudo("X", "+ik", &["#a"])).unwrap();
        r.restore(back);
        assert_eq!(r.snapshot(), snap);
        assert_eq!(r.pseudo_session("x"), Some(sid(42)));
    }

    /// The burst join the router submits for a configured channel: the channel's own TS, opped, no modes.
    fn burst(session: SessionId, channel: &str) -> Action {
        Action::BurstJoin {
            session,
            channel: channel.into(),
            ts: None,
            modes: String::new(),
            args: Vec::new(),
            op: true,
            voice: false,
        }
    }

    fn joins(steps: &[PresenceStep]) -> Vec<String> {
        steps
            .iter()
            .filter_map(|s| match s {
                PresenceStep::Submit {
                    action: Action::BurstJoin { channel, .. },
                    ..
                } => Some(channel.clone()),
                _ => None,
            })
            .collect()
    }

    /// A refused burst join (no `channel.burst` in the grant) falls back to a plain join; a confirmed one, or a
    /// refusal once the pseudo-user is gone, adds nothing.
    #[test]
    fn a_refused_burst_join_falls_back_to_a_plain_join() {
        let mut p = PresenceRouter::new(ME);
        p.register("x", &pseudo("X", "+ik", &["#a"])).unwrap();
        p.on_ready(&empty());
        p.session_assigned("x", sid(5));
        let kind = PresenceAction::BurstJoin("#a".into());
        assert!(p.on_outcome("x", &kind, &Outcome::Confirmed).is_empty());
        assert_eq!(
            p.on_outcome("x", &kind, &Outcome::Refused("scope".into())),
            vec![PresenceStep::Submit {
                instance: "x".into(),
                kind: PresenceAction::Join("#a".into()),
                action: Action::Join {
                    session: sid(5),
                    channel: "#a".into()
                },
            }]
        );
        p.on_quit("x");
        assert!(
            p.on_outcome("x", &kind, &Outcome::Refused("scope".into()))
                .is_empty()
        );
    }

    #[test]
    fn orphans_are_taken_out_of_the_table() {
        let saved = |session: Option<SessionId>| PseudoState {
            session,
            spec: PseudoConfig {
                nick: "N".into(),
                ident: "svc".into(),
                host: "services.example".into(),
                realname: "Service".into(),
                umodes: "+i".into(),
                channels: vec![],
                join: Default::default(),
            },
            introduced: true,
            collisions: 0,
            joins_pending: false,
            seen: false,
        };
        let mut snap = PresenceSnapshot::default();
        snap.pseudos.insert("kept".into(), saved(Some(sid(1))));
        snap.pseudos.insert("gone".into(), saved(Some(sid(2))));
        snap.pseudos.insert("nosession".into(), saved(None));
        snap.pseudos.insert("stealthy".into(), saved(Some(sid(3))));
        let mut p = PresenceRouter::new(ME);
        p.restore(snap);
        p.register("kept", &pseudo("N", "+i", &[])).unwrap();
        p.register("stealthy", &Presence::None).unwrap();
        assert_eq!(
            p.take_orphans(),
            vec![("gone".to_owned(), sid(2)), ("stealthy".to_owned(), sid(3))]
        );
        let left = p.snapshot();
        assert_eq!(left.pseudos.keys().collect::<Vec<_>>(), vec!["kept"]);
        assert!(p.take_orphans().is_empty());
    }

    #[test]
    fn restored_present_pseudo_is_set_again_without_introduce() {
        let mut snap = PresenceSnapshot::default();
        snap.pseudos.insert(
            "x".into(),
            PseudoState {
                session: Some(sid(7)),
                spec: PseudoConfig {
                    nick: "X".into(),
                    ident: "svc".into(),
                    host: "services.example".into(),
                    realname: "Service".into(),
                    umodes: "+i".into(),
                    channels: vec![],
                    join: Default::default(),
                },
                introduced: false,
                collisions: 0,
                joins_pending: false,
                seen: false,
            },
        );
        let mut p = PresenceRouter::new(ME);
        p.restore(snap);
        p.register("x", &pseudo("X", "+i", &[])).unwrap();
        let state = StateBuilder::new().user(7, "X", "svc", "h", "0").build();
        let steps = p.on_ready(&state);
        assert!(steps.contains(&PresenceStep::SetPseudo("x".into(), Some(sid(7)))));
        assert!(introduce_nick(&steps).is_empty());
        assert!(
            !steps
                .iter()
                .any(|s| matches!(s, PresenceStep::NeedSession(_)))
        );
        assert!(p.snapshot().pseudos["x"].introduced);
    }

    fn saved_state(session: u128) -> PseudoState {
        PseudoState {
            session: Some(sid(session)),
            spec: PseudoConfig {
                nick: "X".into(),
                ident: "svc".into(),
                host: "services.example".into(),
                realname: "Service".into(),
                umodes: "+i".into(),
                channels: vec![],
                join: Default::default(),
            },
            introduced: true,
            collisions: 0,
            joins_pending: false,
            seen: false,
        }
    }

    #[test]
    fn restored_pseudo_owned_by_another_member_is_reintroduced() {
        let mut snap = PresenceSnapshot::default();
        snap.pseudos.insert("x".into(), saved_state(7));
        let mut p = PresenceRouter::new(ServerId(900));
        p.restore(snap);
        p.register("x", &pseudo("X", "+i", &[])).unwrap();
        // Session 7 is in the state, but owned by server 1, not by us (900).
        let state = StateBuilder::new().user(7, "X", "svc", "h", "0").build();
        let steps = p.on_ready(&state);
        assert_eq!(steps, vec![PresenceStep::NeedSession("x".into())]);
        // Never routed to the module meanwhile.
        let m = msg(1, InboundTarget::Pseudo(sid(7)));
        assert!(p.route(m, &state, all).deliveries.is_empty());
        let steps = p.session_assigned("x", sid(8));
        assert_eq!(introduce_nick(&steps), vec![("X".to_owned(), sid(8))]);
        assert_eq!(p.pseudo_session("x"), Some(sid(8)));
    }

    #[test]
    fn restore_keeps_the_first_of_duplicate_sessions() {
        let mut snap = PresenceSnapshot::default();
        snap.pseudos.insert("a".into(), saved_state(5));
        snap.pseudos.insert("b".into(), saved_state(5));
        snap.pseudos.insert("c".into(), saved_state(6));
        let mut p = PresenceRouter::new(ME);
        p.restore(snap);
        for i in ["a", "b", "c"] {
            p.register(i, &pseudo("X", "+i", &[])).unwrap();
        }
        assert_eq!(p.pseudo_session("a"), Some(sid(5)));
        assert_eq!(p.pseudo_session("b"), None);
        assert_eq!(p.pseudo_session("c"), Some(sid(6)));
        let m = msg(1, InboundTarget::Pseudo(sid(5)));
        assert_eq!(
            p.route(m.clone(), &empty(), all).deliveries,
            vec![("a".to_owned(), seen(m, &[5]))]
        );
        // A restored session already held by a registered instance is a duplicate too.
        let mut q = PresenceRouter::new(ME);
        q.register("a", &pseudo("X", "+i", &[])).unwrap();
        q.session_assigned("a", sid(5));
        let mut snap = PresenceSnapshot::default();
        snap.pseudos.insert("b".into(), saved_state(5));
        q.restore(snap);
        q.register("b", &pseudo("X", "+i", &[])).unwrap();
        assert_eq!(q.pseudo_session("a"), Some(sid(5)));
        assert_eq!(q.pseudo_session("b"), None);
        assert!(q.take_orphans().is_empty());
    }

    #[test]
    fn present_pseudo_with_changed_nick_is_not_reintroduced() {
        let mut p = PresenceRouter::new(ME);
        p.register("x", &pseudo("NewNick", "+i", &[])).unwrap();
        p.session_assigned("x", sid(3));
        // Live nick differs from the config (e.g. "<nick>_" after a collision retry, or an edited config).
        let state = StateBuilder::new()
            .user(3, "OldNick_", "svc", "h", "0")
            .build();
        assert_eq!(
            p.on_ready(&state),
            vec![PresenceStep::SetPseudo("x".into(), Some(sid(3)))]
        );
    }

    #[test]
    fn present_pseudo_rejoins_only_missing_channels() {
        let mut p = PresenceRouter::new(ME);
        p.register("x", &pseudo("X", "+i", &["#a", "#B"])).unwrap();
        p.session_assigned("x", sid(4));
        let state = StateBuilder::new()
            .user(4, "X", "svc", "h", "0")
            .member("#A", 4, false, false)
            .build();
        let steps = p.on_ready(&state);
        assert_eq!(joins(&steps), vec!["#B".to_owned()]);
        assert!(steps.contains(&PresenceStep::Submit {
            instance: "x".into(),
            kind: PresenceAction::BurstJoin("#B".into()),
            action: burst(sid(4), "#B"),
        }));
        assert!(introduce_nick(&steps).is_empty());
    }

    #[test]
    fn present_pseudo_in_all_channels_gets_no_join() {
        let mut p = PresenceRouter::new(ME);
        p.register("x", &pseudo("X", "+i", &["#a", "#b"])).unwrap();
        p.session_assigned("x", sid(4));
        let state = StateBuilder::new()
            .user(4, "X", "svc", "h", "0")
            .member("#a", 4, false, false)
            .member("#B", 4, false, false)
            .build();
        let steps = p.on_ready(&state);
        assert!(joins(&steps).is_empty());
        assert_eq!(
            steps,
            vec![PresenceStep::SetPseudo("x".into(), Some(sid(4)))]
        );
    }

    #[test]
    fn repeated_register_is_an_error_for_every_presence_kind() {
        let mut p = PresenceRouter::new(ME);
        p.register("n", &Presence::None).unwrap();
        p.register("e", &stealth(&[])).unwrap();
        p.register("s", &stealth(&["s"])).unwrap();
        p.register("x", &pseudo("X", "+i", &[])).unwrap();
        for i in ["n", "e", "s", "x"] {
            assert_eq!(
                p.register(i, &Presence::None),
                Err(PresenceError::AlreadyRegistered(i.into()))
            );
        }
        p.unregister("n");
        p.unregister("e");
        p.register("n", &Presence::None).unwrap();
        p.register("e", &stealth(&[])).unwrap();
    }

    #[test]
    fn collision_then_on_ready_resets_count_and_allows_retry() {
        let mut p = PresenceRouter::new(ME);
        p.register("x", &pseudo("X", "+i", &[])).unwrap();
        ready(&mut p, &empty(), 1);
        let refused = Outcome::Refused("nick in use".into());
        p.on_outcome("x", &PresenceAction::Introduce(sid(1)), &refused);
        // A re-Ready arrives before the retry's NeedSession is served.
        let steps = ready(&mut p, &empty(), 2);
        assert_eq!(introduce_nick(&steps), vec![("X".to_owned(), sid(2))]);
        // The count was reset: the next collision retries again instead of failing.
        let retry = p.on_outcome("x", &PresenceAction::Introduce(sid(2)), &refused);
        assert_eq!(
            retry,
            vec![
                PresenceStep::SetPseudo("x".into(), None),
                PresenceStep::NeedSession("x".into()),
            ]
        );
    }

    #[test]
    fn on_lost_unsets_pseudos_keeps_sessions_and_relink_decides_by_state() {
        let mut p = PresenceRouter::new(ME);
        p.register("x", &pseudo("X", "+i", &[])).unwrap();
        p.register("y", &pseudo("Y", "+i", &[])).unwrap();
        p.register("z", &pseudo("Z", "+i", &[])).unwrap();
        p.register("dbg", &stealth(&["debug"])).unwrap();
        ready(&mut p, &empty(), 1); // x=1, y=2, z=3
        for s in [1, 2] {
            let i = if s == 1 { "x" } else { "y" };
            p.on_outcome(i, &PresenceAction::Introduce(sid(s)), &Outcome::Confirmed);
        }
        p.on_quit("z");

        assert_eq!(
            p.on_lost(),
            vec![
                PresenceStep::SetPseudo("x".into(), None),
                PresenceStep::SetPseudo("y".into(), None),
            ]
        );
        let snap = p.snapshot();
        assert!(snap.pseudos.values().all(|s| !s.introduced));
        assert_eq!(p.pseudo_session("x"), Some(sid(1)));
        assert_eq!(p.pseudo_session("y"), Some(sid(2)));

        // On relink the session-in-state rule decides: x survived the link loss, y did not.
        let state = StateBuilder::new().user(1, "X", "svc", "h", "0").build();
        let steps = p.on_ready(&state);
        assert_eq!(
            steps,
            vec![
                PresenceStep::SetPseudo("x".into(), Some(sid(1))),
                PresenceStep::NeedSession("y".into()),
                PresenceStep::NeedSession("z".into()),
            ]
        );
    }

    #[test]
    fn force_failed_then_unregistered_instance_is_not_reintroduced() {
        let mut p = PresenceRouter::new(ME);
        p.register("x", &pseudo("X", "+i", &["#a"])).unwrap();
        ready(&mut p, &empty(), 1);
        let steps = p.on_outcome(
            "x",
            &PresenceAction::Introduce(sid(1)),
            &Outcome::Refused("no scope".into()),
        );
        assert!(matches!(steps.last(), Some(PresenceStep::Failed(i, _)) if i == "x"));
        p.unregister("x");
        assert!(p.on_ready(&empty()).is_empty());
        assert!(p.session_assigned("x", sid(2)).is_empty());
        assert!(!p.snapshot().pseudos.contains_key("x"));
    }

    /// A pseudo-user killed while the link is up (gone from the state after it was seen) is introduced again,
    /// as ircu2 services do: the module's own pseudo-user is unset, a new session is asked for, and its channels are
    /// joined again once the new user is in the state.
    #[test]
    fn a_killed_pseudo_user_is_introduced_again() {
        let mut p = PresenceRouter::new(ME);
        p.register("x", &pseudo("X", "+i", &["#a"])).unwrap();
        ready(&mut p, &empty(), 1);
        assert_eq!(joins(&p.on_state(&with_user(1))), vec!["#a".to_owned()]);
        assert_eq!(
            p.on_state(&empty()),
            vec![
                PresenceStep::SetPseudo("x".into(), None),
                PresenceStep::NeedSession("x".into()),
            ]
        );
        assert_eq!(p.pseudo_session("x"), None);
        // Nothing more until the new session is assigned.
        assert!(p.on_state(&empty()).is_empty());
        // The configured nick first (the collision count starts over), then the channels.
        assert_eq!(
            introduce_nick(&p.session_assigned("x", sid(2))),
            vec![("X".to_owned(), sid(2))]
        );
        assert_eq!(joins(&p.on_state(&with_user(2))), vec!["#a".to_owned()]);
    }

    /// A confirmation can come before the user is in the state: a pseudo-user never seen is not taken for killed.
    #[test]
    fn a_confirmed_pseudo_user_not_yet_in_the_state_is_not_killed() {
        let mut p = PresenceRouter::new(ME);
        p.register("x", &pseudo("X", "+i", &[])).unwrap();
        ready(&mut p, &empty(), 1);
        p.on_outcome("x", &PresenceAction::Introduce(sid(1)), &Outcome::Confirmed);
        assert!(p.on_state(&empty()).is_empty());
        assert_eq!(p.pseudo_session("x"), Some(sid(1)));
    }

    /// After a link loss the next `on_ready` decides; a missing user is not a kill, and a quit is not either.
    #[test]
    fn a_lost_link_or_a_quit_is_not_a_kill() {
        let mut p = PresenceRouter::new(ME);
        p.register("x", &pseudo("X", "+i", &[])).unwrap();
        p.register("y", &pseudo("Y", "+i", &[])).unwrap();
        ready(&mut p, &empty(), 1); // x=1, y=2
        let both = StateBuilder::new()
            .user(1, "X", "svc", "h", "0")
            .user(2, "Y", "svc", "h", "0")
            .build();
        assert!(p.on_state(&both).is_empty());
        p.on_quit("y");
        let only_x = StateBuilder::new().user(1, "X", "svc", "h", "0").build();
        assert!(p.on_state(&only_x).is_empty());
        p.on_lost();
        assert!(p.on_state(&empty()).is_empty());
        assert_eq!(p.pseudo_session("x"), Some(sid(1)));
    }

    /// A pseudo-user restored by a hot upgrade is seen again by `on_ready`, so a later kill is noticed.
    #[test]
    fn a_restored_pseudo_user_is_watched_after_ready() {
        let mut snap = PresenceSnapshot::default();
        snap.pseudos.insert("x".into(), saved_state(7));
        let mut p = PresenceRouter::new(ME);
        p.restore(snap);
        p.register("x", &pseudo("X", "+i", &[])).unwrap();
        let state = StateBuilder::new()
            .user(7, "X", "svc", "services.example", "127.0.0.1")
            .build();
        p.on_ready(&state);
        assert_eq!(
            p.on_state(&empty()),
            vec![
                PresenceStep::SetPseudo("x".into(), None),
                PresenceStep::NeedSession("x".into()),
            ]
        );
    }

    /// A state with session `session` as a user and no channels.
    fn with_user(session: u128) -> State {
        StateBuilder::new()
            .user(session, "X", "svc", "services.example", "127.0.0.1")
            .build()
    }

    #[test]
    fn pending_joins_survive_snapshot_and_restore() {
        let mut p = PresenceRouter::new(ME);
        p.register("x", &pseudo("X", "+i", &["#a"])).unwrap();
        p.session_assigned("x", sid(5));
        let snap = p.snapshot();
        assert!(snap.pseudos["x"].joins_pending);
        let json = serde_json::to_string(&snap).unwrap();
        let back: PresenceSnapshot = serde_json::from_str(&json).unwrap();
        assert_eq!(back, snap);

        // Restored before and after register: the flag is kept and the joins go out on the state.
        let mut q = PresenceRouter::new(ME);
        q.restore(back.clone());
        q.register("x", &pseudo("X", "+i", &["#a"])).unwrap();
        let mut r = PresenceRouter::new(ME);
        r.register("x", &pseudo("X", "+i", &["#a"])).unwrap();
        r.restore(back);
        for router in [&mut q, &mut r] {
            assert!(router.snapshot().pseudos["x"].joins_pending);
            assert_eq!(
                joins(&router.on_state(&with_user(5))),
                vec!["#a".to_owned()]
            );
            assert!(!router.snapshot().pseudos["x"].joins_pending);
        }
    }

    #[test]
    fn relink_with_session_present_joins_from_on_ready_only() {
        let mut p = PresenceRouter::new(ME);
        p.register("x", &pseudo("X", "+i", &["#a"])).unwrap();
        p.session_assigned("x", sid(5));
        p.on_lost();
        assert!(p.snapshot().pseudos["x"].joins_pending);
        let state = with_user(5);
        let steps = p.on_ready(&state);
        assert_eq!(joins(&steps), vec!["#a".to_owned()]);
        assert!(!p.snapshot().pseudos["x"].joins_pending);
        assert!(p.on_state(&state).is_empty());
    }

    #[test]
    fn quit_clears_pending_joins() {
        let mut p = PresenceRouter::new(ME);
        p.register("x", &pseudo("X", "+i", &["#a"])).unwrap();
        p.session_assigned("x", sid(5));
        p.on_quit("x");
        assert!(!p.snapshot().pseudos["x"].joins_pending);
        assert!(p.on_state(&with_user(5)).is_empty());
    }

    #[test]
    fn duplicate_restored_session_clears_pending_joins() {
        let mut p = PresenceRouter::new(ME);
        p.register("a", &pseudo("X", "+i", &["#a"])).unwrap();
        p.session_assigned("a", sid(5));
        let mut snap = PresenceSnapshot::default();
        snap.pseudos.insert(
            "b".into(),
            PseudoState {
                joins_pending: true,
                ..saved_state(5)
            },
        );
        p.restore(snap);
        p.register("b", &pseudo("X", "+i", &["#b"])).unwrap();
        assert_eq!(p.pseudo_session("b"), None);
        assert!(!p.snapshot().pseudos["b"].joins_pending);
        // Only "a" joins, and only its own channel.
        assert_eq!(joins(&p.on_state(&with_user(5))), vec!["#a".to_owned()]);
    }

    #[test]
    fn timed_out_introduce_keeps_pending_joins_for_a_late_user() {
        let mut p = PresenceRouter::new(ME);
        p.register("x", &pseudo("X", "+i", &["#a"])).unwrap();
        p.session_assigned("x", sid(5));
        assert!(
            p.on_outcome("x", &PresenceAction::Introduce(sid(5)), &Outcome::TimedOut)
                .is_empty()
        );
        assert!(!p.snapshot().pseudos["x"].introduced);
        assert!(p.snapshot().pseudos["x"].joins_pending);
        assert!(p.on_state(&empty()).is_empty());
        // The user lands late, never confirmed: the joins go out anyway, and it counts as introduced.
        assert_eq!(joins(&p.on_state(&with_user(5))), vec!["#a".to_owned()]);
        assert!(p.snapshot().pseudos["x"].introduced);
    }

    /// A pseudo-user in the state is introduced even when its introduce is never confirmed, without channels to join
    /// too; an introduce that times out after that changes nothing.
    #[test]
    fn a_user_in_the_state_is_introduced_without_a_confirmation() {
        let mut p = PresenceRouter::new(ME);
        p.register("x", &pseudo("X", "+i", &[])).unwrap();
        p.session_assigned("x", sid(5));
        assert!(p.on_state(&empty()).is_empty());
        assert!(!p.snapshot().pseudos["x"].introduced);
        assert!(p.on_state(&with_user(5)).is_empty());
        assert!(p.snapshot().pseudos["x"].introduced);
        assert!(
            p.on_outcome("x", &PresenceAction::Introduce(sid(5)), &Outcome::TimedOut)
                .is_empty()
        );
        assert!(p.snapshot().pseudos["x"].introduced);
        assert_eq!(p.pseudo_session("x"), Some(sid(5)));
    }

    /// The pseudo-users not in the state are counted in place, as over the snapshot's table once each has a session.
    #[test]
    fn sessions_not_in_counts_as_the_snapshot_would() {
        let mut p = PresenceRouter::new(ME);
        p.register("x", &pseudo("X", "+i", &[])).unwrap();
        p.register("y", &pseudo("Y", "+i", &[])).unwrap();
        p.register("dbg", &stealth(&["debug"])).unwrap();
        // Registered pseudo-users still to be introduced count, before they have a session; a stealth name does not.
        assert_eq!(p.sessions_not_in(&empty()), 2);
        ready(&mut p, &empty(), 42);
        assert_eq!(p.sessions_not_in(&empty()), 2);
        let state = StateBuilder::new().user(42, "X", "svc", "h", "0").build();
        assert_eq!(p.sessions_not_in(&state), 1);
        // A restored pseudo-user of an instance not registered yet counts too.
        let mut q = PresenceRouter::new(ME);
        q.restore(p.snapshot());
        assert_eq!(q.sessions_not_in(&state), 1);
        q.register("y", &pseudo("Y", "+i", &[])).unwrap();
        assert_eq!(q.sessions_not_in(&state), 1);
        let by_snapshot = |r: &PresenceRouter| {
            r.snapshot()
                .pseudos
                .values()
                .filter(|p| p.session.is_some_and(|s| !state.users.contains_key(&s)))
                .count()
        };
        assert_eq!(q.sessions_not_in(&state), by_snapshot(&q));
        assert_eq!(p.sessions_not_in(&state), by_snapshot(&p));
    }
}
