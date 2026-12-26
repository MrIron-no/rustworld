//! The decorations `derive` takes from the hints (module docs of [`super`], "Recognised hints", "Join kinds" and
//! "Connect kinds", "Member status actors"): removal reasons, part and kick reasons, join kinds, connect kinds and the
//! actors of member status changes.

use std::collections::{BTreeMap, BTreeSet};

use ircu3_core::event::{ModeChange, Payload, ServiceAct};
use ircu3_core::oper::Target;
use ircu3_core::p10::{P10Op, P10Source, ServerNumeric};
use ircu3_core::privs::Priv;
use ircu3_core::rules::{casefold_rfc1459, oper_authority};
use ircu3_core::service::{Scope, grant_of};
use ircu3_core::state::User;
use rustworld_mesh::{Event, SessionId, State};

use crate::event::{ConnectKind, JoinKind};

/// How a session left the network, per the hints.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Removal {
    Quit(String),
    Kill { killer: SessionId, reason: String },
}

/// How a member left a channel, per the hints.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Leave {
    Part(String),
    Kick { by: SessionId, reason: String },
}

/// The decorations extracted from the hints (see the module docs, "Recognised hints").
#[derive(Debug, Default)]
pub(super) struct Hints {
    pub(super) removals: BTreeMap<SessionId, Removal>,
    /// Casefolded channel → member → how it left since its last join among the hints.
    leaves: BTreeMap<String, BTreeMap<SessionId, Leave>>,
    /// Casefolded channel → member → the kind of its last arrival among the hints (module docs, "Join kinds").
    joins: BTreeMap<String, BTreeMap<SessionId, JoinKind>>,
    /// The sessions a live connect among the hints introduced (module docs, "Connect kinds").
    connects: BTreeSet<SessionId>,
    /// Casefolded channel → member → the actors of the last op and voice changes of it among the hints that
    /// happened (module docs, "Member status actors"). A member absent here has no actor.
    status: BTreeMap<String, BTreeMap<SessionId, Actors>>,
}

/// The credits of a member's op and voice changes; `None` when no hint names one.
#[derive(Debug, Default, Clone, Copy)]
struct Actors {
    op: Option<Credit>,
    voice: Option<Credit>,
}

/// The source of a change that happened, and its class (module docs, "Member status actors").
#[derive(Debug, Clone, Copy)]
struct Credit {
    /// The user; `None` for a server.
    actor: Option<SessionId>,
    /// Whether the source has authority of its own over the channel: a server, a user that held op on it in `old`,
    /// or a service's pseudo-user granted `channel.mode`. A plain member's change is not.
    strong: bool,
}

impl Credit {
    /// Whether `self`, a later change, takes the credit from `earlier`: unless `earlier` is strong and `self` not.
    fn replaces(self, earlier: Option<Credit>) -> bool {
        self.strong || !earlier.is_some_and(|e| e.strong)
    }
}

impl Hints {
    /// Records an arrival of `session` in `channel`: `create` for a creation; otherwise a live join, which is a
    /// creation when the channel is in neither `old` nor an earlier arrival among the hints (module docs).
    fn arrive(&mut self, old: &State, channel: &str, session: SessionId, kind: Arrival) {
        let key = casefold_rfc1459(channel);
        let known = old.channels.contains_key(&key) || self.joins.contains_key(&key);
        let kind = match kind {
            Arrival::Join if !known => JoinKind::Create,
            Arrival::Join => JoinKind::Live,
            Arrival::Create => JoinKind::Create,
            Arrival::Burst => JoinKind::Burst,
        };
        if let Some(m) = self.leaves.get_mut(&key) {
            m.remove(&session);
        }
        if let Some(m) = self.status.get_mut(&key) {
            m.remove(&session);
        }
        self.joins.entry(key).or_default().insert(session, kind);
    }

    /// Records `actor` (`None`: a server; `strong`: of the strong class) as the source of the op and voice changes
    /// among `changes` in `channel` that happened: a change is skipped unless it agrees with `new` and differs from
    /// `old` (module docs, "Member status actors"), so a refused or no-op mode takes no credit; a plain member's
    /// change does not take the credit from a strong one.
    fn mode(
        &mut self,
        old: &State,
        new: &State,
        channel: &str,
        actor: Option<SessionId>,
        strong: bool,
        changes: &[ModeChange],
    ) {
        let credit = Credit { actor, strong };
        let key = casefold_rfc1459(channel);
        for c in changes {
            let (target, on, letter) = match c {
                ModeChange::Op { target, on } => (*target, *on, Letter::Op),
                ModeChange::Voice { target, on } => (*target, *on, Letter::Voice),
                _ => continue,
            };
            if !happened(old, new, &key, target, letter, on) {
                continue;
            }
            let a = self
                .status
                .entry(key.clone())
                .or_default()
                .entry(target)
                .or_default();
            let slot = match letter {
                Letter::Op => &mut a.op,
                Letter::Voice => &mut a.voice,
            };
            if credit.replaces(*slot) {
                *slot = Some(credit);
            }
        }
    }

    /// Records a user `actor`'s mode change in `channel`, if it passes the guard; a failing hint is skipped.
    fn user_mode(
        &mut self,
        old: &State,
        new: &State,
        channel: &str,
        actor: SessionId,
        changes: &[ModeChange],
    ) {
        let key = casefold_rfc1459(channel);
        if mode_plausible(old, new, actor, &key) {
            let strong = mode_authoritative(old, new, actor, &key);
            self.mode(old, new, channel, Some(actor), strong, changes);
        }
    }

    /// Forgets the actors recorded so far in `channel` of the letters `o` and `v` among `modes`: a `CLEARMODE` of
    /// them changed its members' status with no user as the source, so a later change starts afresh. Other letters
    /// keep every actor.
    fn wipe(&mut self, channel: &str, modes: &str) {
        let (op, voice) = (modes.contains('o'), modes.contains('v'));
        if let Some(m) = self.status.get_mut(&casefold_rfc1459(channel)) {
            for a in m.values_mut() {
                if op {
                    a.op = None;
                }
                if voice {
                    a.voice = None;
                }
            }
        }
    }

    /// A user `actor`'s `CLEARMODE` of `modes` in `channel`, if it passes the guard; a failing hint is skipped.
    fn user_wipe(
        &mut self,
        old: &State,
        new: &State,
        channel: &str,
        actor: SessionId,
        modes: &str,
    ) {
        if clearmode_plausible(old, new, actor) {
            self.wipe(channel, modes);
        }
    }

    /// Records a burst of `channel` at `ts`: a TS older than the channel's in `old` takes it over, wiping every
    /// member's status. (The status a burst gives its own members has no actor: their arrival drops any.)
    fn burst(&mut self, old: &State, channel: &str, ts: Option<u64>) {
        let key = casefold_rfc1459(channel);
        let older = ts.is_some_and(|ts| {
            old.channels
                .get(&key)
                .is_some_and(|c| ts < c.created.wall_ms / 1000)
        });
        if older {
            self.status.remove(&key);
        }
    }

    /// The actor of `session`'s status change in the channel under casefolded `key` (module docs, "Member status
    /// actors"): its op's actor when `op_changed`, else its voice's; `None` when no hint names one.
    pub(super) fn status_by(
        &self,
        key: &str,
        session: SessionId,
        op_changed: bool,
    ) -> Option<SessionId> {
        let a = self.status.get(key).and_then(|m| m.get(&session))?;
        let credit = if op_changed { a.op } else { a.voice };
        credit.and_then(|c| c.actor)
    }

    /// The kind of `session`'s connect: [`ConnectKind::Live`] when a live connect among the hints introduced it.
    pub(super) fn connect_kind(&self, session: SessionId) -> ConnectKind {
        if self.connects.contains(&session) {
            ConnectKind::Live
        } else {
            ConnectKind::Burst
        }
    }

    /// The kind of `session`'s arrival in the channel under casefolded `key`: [`JoinKind::Burst`] when no hint made it.
    pub(super) fn join_kind(&self, key: &str, session: SessionId) -> JoinKind {
        self.joins
            .get(key)
            .and_then(|m| m.get(&session))
            .copied()
            .unwrap_or(JoinKind::Burst)
    }
}

/// A member status letter.
#[derive(Debug, Clone, Copy)]
enum Letter {
    Op,
    Voice,
}

/// Whether a change of `target`'s `letter` to `on` in the channel under casefolded `key` happened (module docs,
/// "Member status actors"): `target` holds `on` in `new` and did not in `old` (a member new to the channel held
/// neither letter).
fn happened(
    old: &State,
    new: &State,
    key: &str,
    target: SessionId,
    letter: Letter,
    on: bool,
) -> bool {
    let held = |s: &State| {
        s.channels
            .get(key)
            .and_then(|c| c.members.get(&target))
            .map(|m| match letter {
                Letter::Op => m.op,
                Letter::Voice => m.voice,
            })
    };
    held(new) == Some(on) && held(old).unwrap_or(false) != on
}

/// What kind of event brought a member, before the channel's existence decides a join's kind.
#[derive(Debug, Clone, Copy)]
enum Arrival {
    /// A mesh `ChannelJoin` or a P10 `JOIN`.
    Join,
    /// A P10 `CREATE`.
    Create,
    /// A P10 `BURST` member or a service's burst join.
    Burst,
}

impl Hints {
    pub(super) fn from_events(events: &[Event], old: &State, new: &State) -> Self {
        let mut h = Hints::default();
        for e in events {
            match &e.payload {
                Payload::UserConnect { session, .. }
                | Payload::UserRegister { session, .. }
                | Payload::UserIntroduce { session, .. }
                | Payload::HydraIntroduce { session, .. } => {
                    h.connects.insert(*session);
                }
                Payload::UserKill {
                    session,
                    target,
                    reason,
                } => {
                    if !kill_plausible(old, new, *session, *target) {
                        continue;
                    }
                    h.removals.entry(*target).or_insert(Removal::Kill {
                        killer: *session,
                        reason: reason.clone(),
                    });
                }
                Payload::UserQuit { session, reason }
                | Payload::ResumeExpire { session, reason } => {
                    h.removals
                        .entry(*session)
                        .or_insert_with(|| Removal::Quit(reason.clone()));
                }
                Payload::ChannelJoin {
                    session, channel, ..
                } => h.arrive(old, channel, *session, Arrival::Join),
                Payload::ChannelMode {
                    session,
                    channel,
                    changes,
                }
                | Payload::OperMode {
                    session,
                    channel,
                    changes,
                } => h.user_mode(old, new, channel, *session, changes),
                Payload::ClearMode {
                    session,
                    channel,
                    modes,
                } => h.user_wipe(old, new, channel, *session, modes),
                Payload::ServiceAct {
                    act:
                        ServiceAct::Mode { channel, changes }
                        | ServiceAct::OpMode { channel, changes }
                        | ServiceAct::ModeTs {
                            channel, changes, ..
                        }
                        | ServiceAct::OpModeTs {
                            channel, changes, ..
                        },
                    by,
                } => h.mode(old, new, channel, *by, true, changes),
                Payload::ServiceAct {
                    act: ServiceAct::ClearMode { channel, modes },
                    ..
                } => h.wipe(channel, modes),
                Payload::P10Ops { ops } => {
                    for op in ops {
                        match op {
                            P10Op::Nick {
                                session, server, ..
                            } => {
                                if p10_settled(old, new, *server) {
                                    h.connects.insert(*session);
                                }
                            }
                            P10Op::Join {
                                session, channel, ..
                            } => h.arrive(old, channel, *session, Arrival::Join),
                            P10Op::Create {
                                session, channel, ..
                            } => h.arrive(old, channel, *session, Arrival::Create),
                            P10Op::Burst {
                                channel,
                                ts,
                                members,
                                ..
                            } => {
                                h.burst(old, channel, Some(*ts));
                                for m in members {
                                    h.arrive(old, channel, m.session, Arrival::Burst);
                                }
                            }
                            P10Op::Mode {
                                by,
                                channel,
                                changes,
                                ..
                            }
                            | P10Op::OpMode {
                                by,
                                channel,
                                changes,
                            } => match by {
                                P10Source::User(s) => h.user_mode(old, new, channel, *s, changes),
                                P10Source::Server(_) => {
                                    h.mode(old, new, channel, None, true, changes);
                                }
                            },
                            P10Op::ClearMode { by, channel, modes } => match by {
                                P10Source::User(s) => h.user_wipe(old, new, channel, *s, modes),
                                P10Source::Server(_) => h.wipe(channel, modes),
                            },
                            _ => {}
                        }
                    }
                }
                Payload::ServiceAct {
                    act: ServiceAct::BurstJoin { channel, ts, .. },
                    by: Some(by),
                } => {
                    h.burst(old, channel, *ts);
                    h.arrive(old, channel, *by, Arrival::Burst);
                }
                Payload::ChannelPart {
                    session,
                    channel,
                    reason,
                } => {
                    h.leaves
                        .entry(casefold_rfc1459(channel))
                        .or_default()
                        .entry(*session)
                        .or_insert_with(|| Leave::Part(reason.clone()));
                }
                Payload::ChannelKick {
                    session,
                    channel,
                    target,
                    reason,
                } => {
                    let key = casefold_rfc1459(channel);
                    if !kick_plausible(old, new, *session, &key) {
                        continue;
                    }
                    h.leaves
                        .entry(key)
                        .or_default()
                        .entry(*target)
                        .or_insert_with(|| Leave::Kick {
                            by: *session,
                            reason: reason.clone(),
                        });
                }
                _ => {}
            }
        }
        h
    }

    pub(super) fn leave(&self, key: &str, session: SessionId) -> Option<&Leave> {
        self.leaves.get(key).and_then(|m| m.get(&session))
    }
}

/// Whether P10 server `numeric` was settled in `old` (module docs, "Connect kinds"): it and every server on its
/// uplink chain up to the border are known in `old`, not bursting there, and the same links in `new` (the same
/// `start_ts` and `link_ts`, so not split and linked again within the update). Read from the applied states only, so
/// a hint ircu3 refused (a duplicate `SERVER`, an op of another origin) cannot change it.
fn p10_settled(old: &State, new: &State, numeric: ServerNumeric) -> bool {
    let Some(border) = old
        .network
        .as_ref()
        .and_then(|n| n.p10.as_ref())
        .map(|p| p.numeric)
    else {
        return false;
    };
    let mut at = numeric;
    for _ in 0..=old.p10.servers.len() {
        if at == border {
            return true;
        }
        let (Some(was), Some(is)) = (old.p10.servers.get(&at), new.p10.servers.get(&at)) else {
            return false;
        };
        if was.bursting || was.start_ts != is.start_ts || was.link_ts != is.link_ts {
            return false;
        }
        at = was.uplink;
    }
    false
}

/// Whether `user` is a pseudo-user of a service member whose grant in `state`'s network config holds `scope`.
fn service_may(state: &State, user: &User, scope: Scope) -> bool {
    state
        .network
        .as_ref()
        .and_then(|n| grant_of(n, user.owner.server))
        .is_some_and(|g| g.has(scope))
}

/// The guard on a `ChannelKick` hint by `kicker` on the channel under casefolded `key` (module docs, "Rejected
/// hints"): in `old` the kicker was an op of the channel, or (in `old` or `new`) holds an oper grant or is a
/// pseudo-user of a service granted `channel.kick`.
fn kick_plausible(old: &State, new: &State, kicker: SessionId, key: &str) -> bool {
    let op_in_old = old
        .channels
        .get(key)
        .and_then(|c| c.members.get(&kicker))
        .is_some_and(|m| m.op);
    op_in_old
        || [old, new].into_iter().any(|s| {
            s.users
                .get(&kicker)
                .is_some_and(|k| k.oper.is_some() || service_may(s, k, Scope::ChannelKick))
        })
}

/// The guard on a channel mode hint by user `actor` on the channel under casefolded `key` (module docs, "Member
/// status actors"): in `old` or `new` the actor is a member of the channel, or is a pseudo-user of a service granted
/// `channel.mode`.
fn mode_plausible(old: &State, new: &State, actor: SessionId, key: &str) -> bool {
    [old, new].into_iter().any(|s| {
        s.channels
            .get(key)
            .is_some_and(|c| c.members.contains_key(&actor))
            || s.users
                .get(&actor)
                .is_some_and(|u| service_may(s, u, Scope::ChannelMode))
    })
}

/// Whether user `actor`'s channel mode hint on the channel under casefolded `key` is of the strong class (module
/// docs, "Member status actors"): the actor held op on the channel in `old`, or, in `old` or `new`, is a pseudo-user
/// of a service granted `channel.mode`.
fn mode_authoritative(old: &State, new: &State, actor: SessionId, key: &str) -> bool {
    old.channels
        .get(key)
        .and_then(|c| c.members.get(&actor))
        .is_some_and(|m| m.op)
        || [old, new].into_iter().any(|s| {
            s.users
                .get(&actor)
                .is_some_and(|u| service_may(s, u, Scope::ChannelMode))
        })
}

/// The guard on a `CLEARMODE` hint by user `actor` (module docs, "Rejected hints"): in `old` or `new`, the actor's
/// oper grant resolves to the `OPMODE` privilege network-wide (ircu3 `apply_oper::may_force`), or the actor is a
/// pseudo-user of a service granted `channel.clearmode`.
fn clearmode_plausible(old: &State, new: &State, actor: SessionId) -> bool {
    [old, new].into_iter().any(|s| {
        s.users.get(&actor).is_some_and(|u| {
            oper_authority(s, u).is_some_and(|a| a.may(Priv::Opmode, Target::Network))
                || service_may(s, u, Scope::ChannelClearmode)
        })
    })
}

/// The guard on a `UserKill` hint by `killer` on `target` (module docs, "Rejected hints"): in `old` or in `new`, the
/// killer's oper grant resolves to the `KILL` privilege with a scope covering the target's server (as of `old`), or
/// the killer is a pseudo-user of a service granted `user.kill`.
fn kill_plausible(old: &State, new: &State, killer: SessionId, target: SessionId) -> bool {
    let Some(t) = old.users.get(&target) else {
        // Not in `old`: the hint decorates nothing (only users of `old` are removed).
        return false;
    };
    [old, new].into_iter().any(|s| {
        s.users.get(&killer).is_some_and(|k| {
            oper_authority(s, k).is_some_and(|a| a.may(Priv::Kill, Target::Server(t.owner.server)))
                || service_may(s, k, Scope::UserKill)
        })
    })
}
