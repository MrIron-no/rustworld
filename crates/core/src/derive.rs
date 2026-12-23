//! Pure derivation of network events from successive live states and hints.
//!
//! The actor calls [`derive_live`] on every live update the mesh reports: `old` is the state modules saw last, `new`
//! the next one, and `hints` the ircu3 events inserted between them. The events are notifications of what changed;
//! the state itself (the snapshot) is the truth.
//!
//! # Live updates and silent correction
//! [`derive_live`] derives the events of one live update: ircu3 inserted the events `hints` (in order) and its state
//! moved from `old` to `new`.
//! - An **ordinary** update (`full == false`) moved the state exactly by applying `hints` at the end, so every change
//!   between `old` and `new` is theirs: the result is [`derive()`] of the pair, and the oracle below holds for it.
//! - A **full** update (a rewind after an out-of-order arrival, a released stall, a loaded log) may have moved the
//!   state by more: an event placed earlier makes later ones apply differently, or not at all. The result keeps only
//!   the events of [`derive()`] inside the footprint of `hints` (the users, memberships, channels and network lists
//!   they touch; everything for a network-wide payload or a change of side; config and link events for a changed
//!   config version), in their order. The rest are corrections and are applied silently: `new` (the snapshot) holds
//!   them, but no event announces them, so a module cache folded from events can drift from the snapshot after a
//!   rewind. The snapshot is the truth.
//!
//! The footprint is a heuristic: a correction to a subject the hints also touch is emitted with them, and the effects
//! of a held event that a full update released are silent unless the hints touch the same subject.
//!
//! # State decides, hints decorate
//! Which events exist is decided by comparing `old` and `new` alone. Hints only supply a reason or an actor for an
//! event the comparison already produced; a hint with no matching state change produces nothing. The result is exact:
//! `ServiceView::from_state(old).apply_all(&derive(old, new, hints)) == ServiceView::from_state(new)`, in the terms
//! of [`ServiceView::apply`](crate::view::ServiceView::apply) and the encodings documented in [`crate::view`].
//!
//! Recognised hints (ircu3 `Payload`s):
//! - `UserKill { session: killer, target, reason }`: the target's removal is a `UserKilled` with `reason`, `by` the
//!   killer's nick (from `old`, else `new`), if the hint passes the guard (see "Rejected hints");
//! - `UserQuit { session, reason }` and `ResumeExpire { session, reason }` (a held session's deadline passed): the
//!   quit reason (`hinted: true`). Without a hint a removed user quits with `"Quit"` and `hinted: false`;
//!
//!   for a session, the **first** of these hints counts (a removed session cannot come back, so later ones were
//!   no-ops);
//! - `ChannelKick { session: kicker, channel, target, reason }`: the target's removal from the channel is a `Kick` by
//!   the kicker with `reason`, if the hint passes the guard (see "Rejected hints");
//! - `ChannelPart { session, channel, reason }`: the part reason. Without a hint a removed member parts with `""`;
//!
//!   for a (channel, session), the first part or kick **after the last `ChannelJoin`** among the hints counts (an
//!   earlier removal was undone by the rejoin; a later one was a no-op).
//!
//! Other removals (a `Partition`, a `Merge`, P10 lines) carry no recognised hint and get the defaults.
//!
//! # Join kinds
//! Each `Join` carries a [`JoinKind`], GNUWorld's tell of a `JOIN`, a `CREATE` and a `BURST` line, from the last
//! hint among `hints` that brought the member into the channel:
//! - `ChannelJoin` and a P10 `JOIN` (in `P10Ops`): [`JoinKind::Live`], or [`JoinKind::Create`] when the channel is in
//!   neither `old` nor an earlier such hint (GNUWorld's `msg_J` turns a `JOIN` to an unknown channel into a create);
//! - a P10 `CREATE`: [`JoinKind::Create`];
//! - a member of a P10 `BURST`, and a service's `BurstJoin` (`ServiceAct`, its `by`): [`JoinKind::Burst`].
//!
//! A membership no such hint accounts for (a `Merge` of a linking server, a correction of a full update) is
//! [`JoinKind::Burst`]. The channel's existence is judged by `old` and the earlier hints, so a channel emptied and
//! joined again within one update counts its rejoin as live.
//!
//! # Connect kinds
//! Each `UserConnected` carries a [`ConnectKind`], GNUWorld's tell of a client's `NICK` from a net burst (`OnNick` with
//! `isBursting()`, mod.cservice cservice.cc 4467-4473):
//! - a mesh `UserConnect`, `UserRegister`, `UserIntroduce` or `HydraIntroduce` among `hints`: [`ConnectKind::Live`];
//! - a P10 `NICK` introduction (in `P10Ops`) from a server that is not bursting, nor any server between it and the
//!   border, as `old` and the earlier hints leave them (a `SERVER` line's `bursting`, cleared by `END_OF_BURST`):
//!   [`ConnectKind::Live`];
//! - any other user (a `Merge` of a linking server or a heal, which brings users in its side states and replays no
//!   connect, a P10 burst, a correction of a full update): [`ConnectKind::Burst`].
//!
//! # Rejected hints
//! The log also holds events ircu3 refused when applying them (a kick by a non-op, a kill by a non-oper, an act
//! whose authority a rewind voided). Such a hint must not label a removal that something else caused, so kick and kill
//! hints pass a guard first; a hint that fails it is skipped as if absent, and a later hint (or the default) decides.
//!
//! ircu3 decides authority at the event's position in the log, which `derive` does not see: it only has `old` and
//! `new`. The guard approximates that position by the two ends:
//! - `ChannelKick` (ircu3 `apply_channel::kick`: the kicker is an op of the channel at that point; a service member's
//!   pseudo-user granted `channel.kick` needs no op, `apply_service`): accepted when the kicker is a member with op of
//!   that channel in `old`, or, in `old` or `new`, holds any oper grant (it may have opped itself with `OPMODE`) or
//!   is a pseudo-user of a service member whose grant holds `channel.kick`;
//! - `UserKill` (ircu3 `apply_oper::kill`: the killer's grant resolves, via `rules::oper_authority`, to `KILL` with a
//!   scope covering the target's server; a service member's pseudo-user needs `user.kill`, `service::check`): accepted
//!   when that holds for the killer in `old` or in `new` (the target's server as of `old`).
//!
//! Limits of the approximation: a channel op taken after `old` (even one still held in `new`, such as the creator of
//! a channel made in the interval), an oper grant or service scope held only between `old` and `new`, and the
//! protections ircu3 adds (a `+k` channel service cannot be kicked or killed, a
//! service cannot kill another service's pseudo-user, the event's origin must own the actor) are not seen. So a
//! genuine kick or kill can be labelled a `Part` / `UserQuit`, and a refused one by a then-privileged actor can label
//! a removal as `Kick` / `UserKilled` with its reason and actor. That is all a wrong guess can do: which events exist,
//! and so the view, is decided by `old` and `new` alone and never by a hint.
//!
//! # Output order
//! 1. `NetConfigChanged` when the network config version differs (with the new version), then `ServerSplit` /
//!    `ServerLinked` for each member of the new config whose link state flipped, in `ServerId` order (see "Link
//!    events");
//! 2. `UserQuit` / `UserKilled` for sessions gone, in `SessionId` order. Their channel memberships go with them: no
//!    `Part` is emitted for them;
//! 3. `NickChange` for sessions in both states whose nick differs, ordered so that no new nick equals a nick still
//!    held by another user at that point (the quits of step 2 have released theirs). A rename cycle (two users
//!    swapping nicks) is broken by taking the lowest pending `SessionId` first, so two users briefly share a nick, as
//!    in ircu3's `irc::diff`. The view keys users by session, so this order only matters to modules that track nicks;
//! 4. `UserConnected` for new sessions in `SessionId` order, each immediately followed by `AccountChange`,
//!    `UserModeChange`, `OperChange` and `HydraChange` for each field that is not default. Every nick a new user takes
//!    has been released by steps 2 and 3;
//! 5. per session present in both states, in `SessionId` order: `AccountChange`, `UserModeChange` (including `+i`),
//!    `OperChange`, `HydraChange` (exactly when Hydra presence flips; never for a change of standbys only);
//! 6. per channel, in casefolded-name order:
//!    1. `ChannelCreated` (new channel);
//!    2. `Part` / `Kick` for members gone whose user still exists, in `SessionId` order;
//!    3. `Join` for new members, in `SessionId` order;
//!    4. `MemberStatus` for status changes and for new members with op or voice, in `SessionId` order;
//!    5. `ChannelModeChange`;
//!    6. `BanRemoved`, then `BanAdded` (by state key, emitting the mask; a mask whose case changed under the same key
//!       is a removal of the old mask and an addition of the new one);
//!    7. `TopicChange` when the text changed (not for a setter or time change only);
//!    8. `ChannelDestroyed` (channel gone): after its `Part`s / `Kick`s, with no mode, ban or topic events;
//! 7. `GlineRemoved`, `GlineChanged` (a record in both states whose [`GlineInfo`] differs: active state, reason,
//!    setter, expiry, lifetime or the case of the mask; a `lastmod` change alone is not seen), `GlineAdded`,
//!    `JupeRemoved`, `JupeChanged` (likewise, by [`JupeInfo`]: active state, reason, setter, expiry or the case of the
//!    server name), `JupeAdded` (each by state key).
//!
//! Channel events carry the channel's display name (`Channel::name`) from `new`, else from `old`.
//!
//! # Link events
//! A member is linked in a state unless that state has a side (after a partition) that leaves it out; its absence
//! time is `State::absent_since` (the same definitions as [`crate::query::ServerInfo`]). A member of the new config
//! that was linked in `old` and is not in `new` gets a `ServerSplit` with the time it left; the reverse gets a
//! `ServerLinked`. A member not configured in `old` counts as linked there, so a member added while linked yields
//! nothing (only `NetConfigChanged`), and one added while outside the side is split. A member dropped from the config
//! yields nothing either. Members are matched by `ServerId`; the event names the member as the new config does.
//!
//! RustWorld's own member never appears: the state it follows is the branch of its own node, whose side always
//! holds that node (a partition is emitted for, and applied on, the side its emitter is on), so it is linked in every
//! state it sees.
//!
//! Link state is not part of the view (see [`ServiceView::apply`](crate::view::ServiceView::apply)): these events
//! are exact about link flips but change nothing in it, and the oracle above holds with them as no-ops.
//!
//! An applied network config is never dropped by ircu3; should `new` have none while `old` has one, no event is
//! emitted (the view cannot express it).

use std::collections::{BTreeMap, BTreeSet};

use ircu3_core::event::{Payload, ServiceAct};
use ircu3_core::oper::Target;
use ircu3_core::p10::{P10Op, ServerNumeric};
use ircu3_core::privs::Priv;
use ircu3_core::rules::{casefold_rfc1459, oper_authority};
use ircu3_core::service::{Scope, grant_of};
use ircu3_core::state::{Channel, Membership, User};
use rustworld_mesh::{Event, SessionId, State};

use crate::event::{ConnectKind, JoinKind, NetEvent};
use crate::footprint::Footprint;
use crate::query::{GlineInfo, JupeInfo, member_absent_since_ms, member_linked};
use crate::view::{PARAM_MODES, channel_modes, umode_letters};

/// Default quit reason when no hint gives one.
pub const DEFAULT_QUIT_REASON: &str = "Quit";

/// How a session left the network, per the hints.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Removal {
    Quit(String),
    Kill { killer: SessionId, reason: String },
}

/// How a member left a channel, per the hints.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Leave {
    Part(String),
    Kick { by: SessionId, reason: String },
}

/// The decorations extracted from the hints (see the module docs, "Recognised hints").
#[derive(Debug, Default)]
struct Hints {
    removals: BTreeMap<SessionId, Removal>,
    /// Casefolded channel → member → how it left since its last join among the hints.
    leaves: BTreeMap<String, BTreeMap<SessionId, Leave>>,
    /// Casefolded channel → member → the kind of its last arrival among the hints (module docs, "Join kinds").
    joins: BTreeMap<String, BTreeMap<SessionId, JoinKind>>,
    /// The sessions a live connect among the hints introduced (module docs, "Connect kinds").
    connects: BTreeSet<SessionId>,
    /// The P10 servers as the hints leave them so far: whether each is bursting, and its uplink.
    p10: BTreeMap<ServerNumeric, (bool, ServerNumeric)>,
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
        self.joins.entry(key).or_default().insert(session, kind);
    }

    /// Whether P10 server `numeric`, or a server on its way to the border, is bursting (GNUWorld's `isBursting()` of
    /// the uplink or the client's server, cservice.cc 4467-4470).
    fn p10_bursting(&self, numeric: ServerNumeric) -> bool {
        let mut at = numeric;
        for _ in 0..=self.p10.len() {
            match self.p10.get(&at) {
                Some((true, _)) => return true,
                Some((false, up)) if *up != at => at = *up,
                _ => return false,
            }
        }
        false
    }

    /// The kind of `session`'s connect: [`ConnectKind::Live`] when a live connect among the hints introduced it.
    fn connect_kind(&self, session: SessionId) -> ConnectKind {
        if self.connects.contains(&session) {
            ConnectKind::Live
        } else {
            ConnectKind::Burst
        }
    }

    /// The kind of `session`'s arrival in the channel under casefolded `key`: [`JoinKind::Burst`] when no hint made it.
    fn join_kind(&self, key: &str, session: SessionId) -> JoinKind {
        self.joins
            .get(key)
            .and_then(|m| m.get(&session))
            .copied()
            .unwrap_or(JoinKind::Burst)
    }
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
    fn from_events(events: &[Event], old: &State, new: &State) -> Self {
        let mut h = Hints {
            p10: old
                .p10
                .servers
                .iter()
                .map(|(n, s)| (*n, (s.bursting, s.uplink)))
                .collect(),
            ..Hints::default()
        };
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
                Payload::P10Ops { ops } => {
                    for op in ops {
                        match op {
                            P10Op::Server {
                                numeric,
                                uplink,
                                bursting,
                                ..
                            } => {
                                h.p10.insert(*numeric, (*bursting, *uplink));
                            }
                            P10Op::EndOfBurst { numeric } => {
                                if let Some(s) = h.p10.get_mut(numeric) {
                                    s.0 = false;
                                }
                            }
                            P10Op::Squit { numeric, .. } => {
                                h.p10.remove(numeric);
                            }
                            P10Op::Nick {
                                session, server, ..
                            } => {
                                if !h.p10_bursting(*server) {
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
                                channel, members, ..
                            } => {
                                for m in members {
                                    h.arrive(old, channel, m.session, Arrival::Burst);
                                }
                            }
                            _ => {}
                        }
                    }
                }
                Payload::ServiceAct {
                    act: ServiceAct::BurstJoin { channel, .. },
                    by: Some(by),
                } => h.arrive(old, channel, *by, Arrival::Burst),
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

    fn leave(&self, key: &str, session: SessionId) -> Option<&Leave> {
        self.leaves.get(key).and_then(|m| m.get(&session))
    }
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

/// The events that take modules from state `old` to state `new`. Pure and deterministic; see the module docs for the
/// hint rules and the output order.
pub fn derive(old: &State, new: &State, hints: &[Event]) -> Vec<NetEvent> {
    let hints = Hints::from_events(hints, old, new);
    let mut out = Vec::new();

    // 1. Network config.
    let old_version = old.network.as_ref().map(|n| n.version);
    if let Some(version) = new.network.as_ref().map(|n| n.version)
        && old_version != Some(version)
    {
        out.push(NetEvent::NetConfigChanged { version });
    }
    link_events(old, new, &mut out);

    // 2. Users gone.
    for (session, u) in &old.users {
        if new.users.contains_key(session) {
            continue;
        }
        out.push(match hints.removals.get(session) {
            Some(Removal::Kill { killer, reason }) => NetEvent::UserKilled {
                session: *session,
                nick: u.nick.clone(),
                by: old
                    .users
                    .get(killer)
                    .or_else(|| new.users.get(killer))
                    .map(|k| k.nick.clone()),
                reason: reason.clone(),
            },
            Some(Removal::Quit(reason)) => NetEvent::UserQuit {
                session: *session,
                nick: u.nick.clone(),
                reason: reason.clone(),
                hinted: true,
            },
            None => NetEvent::UserQuit {
                session: *session,
                nick: u.nick.clone(),
                reason: DEFAULT_QUIT_REASON.to_string(),
                hinted: false,
            },
        });
    }

    // 3. Nick changes.
    nick_changes(old, new, &mut out);

    // 4. Users connected.
    for (session, u) in &new.users {
        if old.users.contains_key(session) {
            continue;
        }
        out.push(NetEvent::UserConnected {
            session: *session,
            nick: u.nick.clone(),
            kind: hints.connect_kind(*session),
        });
        user_fields(*session, None, u, &mut out);
    }

    // 5. Field changes of users present in both.
    for (session, u) in &new.users {
        if let Some(o) = old.users.get(session) {
            user_fields(*session, Some(o), u, &mut out);
        }
    }

    // 6. Channels.
    let keys: BTreeSet<&String> = old.channels.keys().chain(new.channels.keys()).collect();
    for key in keys {
        channel_events(
            key,
            old.channels.get(key),
            new.channels.get(key),
            new,
            &hints,
            &mut out,
        );
    }

    // 7. Network lists.
    gline_events(old, new, &mut out);
    jupe_events(old, new, &mut out);

    out
}

/// The events for a live update from `old` to `new`, given the ircu3 events inserted with it (`hints`, in order) and
/// whether the update was `full` (see the module docs, "Live updates and silent correction").
///
/// An ordinary update (`full == false`) derives exactly [`derive()`]. A full update keeps the events of [`derive()`]
/// that lie inside the hints' footprint, in their order, and drops the rest: the corrections are applied silently.
pub fn derive_live(old: &State, new: &State, hints: &[Event], full: bool) -> Vec<NetEvent> {
    let events = derive(old, new, hints);
    if !full {
        return events;
    }
    let fp = Footprint::of(hints, old, new);
    events.into_iter().filter(|e| fp.admits(e)).collect()
}

/// Step 1, link events: members of `new`'s config whose link state differs from `old` (module docs, "Link events").
fn link_events(old: &State, new: &State, out: &mut Vec<NetEvent>) {
    let Some(net) = &new.network else {
        return;
    };
    let mut members: Vec<_> = net.members.iter().collect();
    members.sort_by_key(|m| m.id);
    let configured_before = |id| {
        old.network
            .as_ref()
            .is_some_and(|n| n.members.iter().any(|m| m.id == id))
    };
    for m in members {
        let was = !configured_before(m.id) || member_linked(old, m.id);
        let is = member_linked(new, m.id);
        match (was, is) {
            (true, false) => out.push(NetEvent::ServerSplit {
                name: m.name.clone(),
                since_ms: member_absent_since_ms(new, m.id),
            }),
            (false, true) => out.push(NetEvent::ServerLinked {
                name: m.name.clone(),
            }),
            _ => {}
        }
    }
}

/// Step 7 for G-lines: records gone, records changed, records new, each in key order.
fn gline_events(old: &State, new: &State, out: &mut Vec<NetEvent>) {
    // Equal versions mean equal contents (ircu3 `Glines::version`): the common case of no G-line change costs nothing.
    if old.glines.version() == new.glines.version() {
        return;
    }
    out.extend(
        old.glines
            .keys()
            .filter(|k| !new.glines.contains_key(*k))
            .map(|k| NetEvent::GlineRemoved { mask: k.clone() }),
    );
    for (k, g) in &new.glines {
        if let Some(o) = old.glines.get(k)
            && !GlineInfo::same_record(o, g)
        {
            out.push(NetEvent::GlineChanged {
                info: GlineInfo::from_gline(g),
            });
        }
    }
    out.extend(
        new.glines
            .iter()
            .filter(|(k, _)| !old.glines.contains_key(*k))
            .map(|(k, g)| NetEvent::GlineAdded {
                mask: k.clone(),
                info: GlineInfo::from_gline(g),
            }),
    );
}

/// Step 3: renames of sessions in both states, ordered so no new nick is still held by another user (module docs).
fn nick_changes(old: &State, new: &State, out: &mut Vec<NetEvent>) {
    // Casefolded nick → holder, for every user that survives step 2.
    let mut held: BTreeMap<String, SessionId> = BTreeMap::new();
    // Pending renames, in SessionId order.
    let mut pending: Vec<(SessionId, &str, &str)> = Vec::new();
    for (session, o) in &old.users {
        let Some(n) = new.users.get(session) else {
            continue;
        };
        held.insert(casefold_rfc1459(&o.nick), *session);
        if o.nick != n.nick {
            pending.push((*session, &o.nick, &n.nick));
        }
    }
    while !pending.is_empty() {
        // The first rename whose new nick is free (or the renamer's own, a case change); in a cycle, the lowest
        // pending session (index 0), which then briefly shares its new nick with the user still holding it.
        let idx = pending
            .iter()
            .position(|(s, _, nick)| {
                held.get(&casefold_rfc1459(nick))
                    .is_none_or(|holder| holder == s)
            })
            .unwrap_or(0);
        let (session, old_nick, new_nick) = pending.remove(idx);
        let old_key = casefold_rfc1459(old_nick);
        if held.get(&old_key) == Some(&session) {
            held.remove(&old_key);
        }
        held.insert(casefold_rfc1459(new_nick), session);
        out.push(NetEvent::NickChange {
            session,
            old: old_nick.to_string(),
            new: new_nick.to_string(),
        });
    }
}

/// Steps 4 and 5: the per-user field events from `old` (`None`: a new user, all fields default) to `new`.
fn user_fields(session: SessionId, old: Option<&User>, new: &User, out: &mut Vec<NetEvent>) {
    let old_account = old.and_then(|u| u.account.as_ref());
    if old_account != new.account.as_ref() {
        out.push(NetEvent::AccountChange {
            session,
            account: new.account.clone(),
        });
    }
    let old_modes = old
        .map(|u| umode_letters(u.invisible, &u.umodes))
        .unwrap_or_default();
    let new_modes = umode_letters(new.invisible, &new.umodes);
    if old_modes != new_modes {
        out.push(NetEvent::UserModeChange {
            session,
            added: new_modes.difference(&old_modes).collect(),
            removed: old_modes.difference(&new_modes).collect(),
        });
    }
    let old_oper = old.is_some_and(|u| u.oper.is_some());
    if old_oper != new.oper.is_some() {
        out.push(NetEvent::OperChange {
            session,
            oper: new.oper.is_some(),
        });
    }
    // HydraChange toggles: emit it only when presence flips, never for standby changes.
    let old_hydra = old.is_some_and(|u| u.hydra.is_some());
    if old_hydra != new.hydra.is_some() {
        out.push(NetEvent::HydraChange { session });
    }
}

/// Step 6 for one channel (`key` casefolded), present in `old`, `new` or both.
fn channel_events(
    key: &str,
    old: Option<&Channel>,
    new: Option<&Channel>,
    new_state: &State,
    hints: &Hints,
    out: &mut Vec<NetEvent>,
) {
    let Some(name) = new.or(old).map(|c| c.name.clone()) else {
        return;
    };
    let empty = BTreeMap::new();
    let old_members: &BTreeMap<SessionId, Membership> = old.map_or(&empty, |c| &c.members);
    let new_members: &BTreeMap<SessionId, Membership> = new.map_or(&empty, |c| &c.members);

    // 6.1 Created.
    if old.is_none() {
        out.push(NetEvent::ChannelCreated {
            channel: name.clone(),
        });
    }

    // 6.2 Members gone whose user still exists (a quit removed the others).
    for session in old_members.keys() {
        if new_members.contains_key(session) || !new_state.users.contains_key(session) {
            continue;
        }
        out.push(match hints.leave(key, *session) {
            Some(Leave::Kick { by, reason }) => NetEvent::Kick {
                channel: name.clone(),
                target: *session,
                by: Some(*by),
                reason: reason.clone(),
            },
            Some(Leave::Part(reason)) => NetEvent::Part {
                channel: name.clone(),
                session: *session,
                reason: reason.clone(),
            },
            None => NetEvent::Part {
                channel: name.clone(),
                session: *session,
                reason: String::new(),
            },
        });
    }

    let Some(new) = new else {
        // 6.8 Destroyed: its modes, bans and topic go with it.
        out.push(NetEvent::ChannelDestroyed { channel: name });
        return;
    };

    // 6.3 Joins.
    for session in new_members.keys() {
        if !old_members.contains_key(session) {
            out.push(NetEvent::Join {
                channel: name.clone(),
                session: *session,
                kind: hints.join_kind(key, *session),
            });
        }
    }

    // 6.4 Member status.
    for (session, m) in new_members {
        let before = old_members
            .get(session)
            .map_or((false, false), |o| (o.op, o.voice));
        if before != (m.op, m.voice) {
            out.push(NetEvent::MemberStatus {
                channel: name.clone(),
                session: *session,
                op: m.op,
                voice: m.voice,
            });
        }
    }

    // 6.5 Modes.
    let old_modes = old.map(|c| channel_modes(&c.modes)).unwrap_or_default();
    let new_modes = channel_modes(&new.modes);
    let removed: String = old_modes
        .keys()
        .filter(|l| !new_modes.contains_key(l))
        .collect();
    let added: Vec<(char, &Option<String>)> = new_modes
        .iter()
        .filter(|(l, arg)| old_modes.get(l) != Some(*arg))
        .map(|(l, arg)| (*l, arg))
        .collect();
    if !removed.is_empty() || !added.is_empty() {
        out.push(NetEvent::ChannelModeChange {
            channel: name.clone(),
            added: added.iter().map(|(l, _)| *l).collect(),
            removed,
            args: added
                .iter()
                .filter(|(l, _)| PARAM_MODES.contains(l))
                .filter_map(|(_, arg)| (*arg).clone())
                .collect(),
        });
    }

    // 6.6 Bans, by state key; a mask change under the same key is a removal and an addition.
    let no_bans = BTreeMap::new();
    let old_bans = old.map_or(&no_bans, |c| &c.bans);
    for (k, entry) in old_bans {
        if new.bans.get(k).is_none_or(|n| n.mask != entry.mask) {
            out.push(NetEvent::BanRemoved {
                channel: name.clone(),
                mask: entry.mask.clone(),
            });
        }
    }
    for (k, entry) in &new.bans {
        if old_bans.get(k).is_none_or(|o| o.mask != entry.mask) {
            out.push(NetEvent::BanAdded {
                channel: name.clone(),
                mask: entry.mask.clone(),
            });
        }
    }

    // 6.7 Topic text.
    let old_text = old.and_then(|c| c.topic.as_ref()).map(|t| t.text.as_str());
    let new_text = new.topic.as_ref().map(|t| t.text.as_str());
    if old_text != new_text {
        out.push(NetEvent::TopicChange {
            channel: name,
            topic: new_text.map(str::to_string),
            by: new
                .topic
                .as_ref()
                .map(|t| t.set_by.clone())
                .filter(|s| !s.is_empty()),
        });
    }
}

/// Step 7 for jupes: records gone, records changed, records new, each in key order.
fn jupe_events(old: &State, new: &State, out: &mut Vec<NetEvent>) {
    out.extend(
        old.jupes
            .keys()
            .filter(|k| !new.jupes.contains_key(*k))
            .map(|k| NetEvent::JupeRemoved { mask: k.clone() }),
    );
    for (k, j) in &new.jupes {
        if let Some(o) = old.jupes.get(k)
            && !JupeInfo::same_record(o, j)
        {
            out.push(NetEvent::JupeChanged {
                info: JupeInfo::from_jupe(j),
            });
        }
    }
    out.extend(
        new.jupes
            .iter()
            .filter(|(k, _)| !old.jupes.contains_key(*k))
            .map(|(k, j)| NetEvent::JupeAdded {
                mask: k.clone(),
                info: JupeInfo::from_jupe(j),
            }),
    );
}
