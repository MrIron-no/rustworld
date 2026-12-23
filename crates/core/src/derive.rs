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
//! Channel modes (mesh `ChannelMode`, `OperMode` and `ClearMode`, a service's `Mode`, `OpMode` and `ClearMode` acts,
//! P10 `MODE`, `OPMODE`, `CLEARMODE` and `BURST`) supply the actor of a `MemberStatus` (see "Member status actors").
//!
//! # Join kinds
//! Each `Join` carries a [`JoinKind`](crate::event::JoinKind), GNUWorld's tell of a `JOIN`, a `CREATE` and a `BURST` line, from the last
//! hint among `hints` that brought the member into the channel:
//! - `ChannelJoin` and a P10 `JOIN` (in `P10Ops`): [`JoinKind::Live`](crate::event::JoinKind::Live), or [`JoinKind::Create`](crate::event::JoinKind::Create) when the channel is in
//!   neither `old` nor an earlier such hint (GNUWorld's `msg_J` turns a `JOIN` to an unknown channel into a create);
//! - a P10 `CREATE`: [`JoinKind::Create`](crate::event::JoinKind::Create);
//! - a member of a P10 `BURST`, and a service's `BurstJoin` (`ServiceAct`, its `by`): [`JoinKind::Burst`](crate::event::JoinKind::Burst).
//!
//! A membership no such hint accounts for (a `Merge` of a linking server, a correction of a full update) is
//! [`JoinKind::Burst`](crate::event::JoinKind::Burst). The channel's existence is judged by `old` and the earlier hints, so a channel emptied and
//! joined again within one update counts its rejoin as live.
//!
//! # Connect kinds
//! Each `UserConnected` carries a [`ConnectKind`](crate::event::ConnectKind), GNUWorld's tell of a client's `NICK` from a net burst (`OnNick` with
//! `isBursting()`, mod.cservice cservice.cc 4467-4473):
//! - a mesh `UserConnect`, `UserRegister`, `UserIntroduce` or `HydraIntroduce` among `hints` (a service member's
//!   pseudo-users included): [`ConnectKind::Live`](crate::event::ConnectKind::Live);
//! - a P10 `NICK` introduction (in `P10Ops`) from a server that was settled in `old`: it and every server between it
//!   and the border known in `old`, not bursting there (a `SERVER` line's `bursting`, cleared by `END_OF_BURST`), and
//!   the same links in `new` (not split and linked again within the update): [`ConnectKind::Live`](crate::event::ConnectKind::Live). The rule reads
//!   the applied states only, never the update's `SERVER`, `END_OF_BURST` or `SQUIT` lines, so a line ircu3 refused
//!   cannot sway it. The cost is in the safe direction: a client that connects just after its server's
//!   `END_OF_BURST`, in the same update as that line, is a burst (bound silently, not greeted);
//! - any other user (a `Merge` of a linking server or a heal, which brings users in its side states and replays no
//!   connect, a P10 burst, a correction of a full update): [`ConnectKind::Burst`](crate::event::ConnectKind::Burst).
//!
//! # Member status actors
//! Each `MemberStatus` carries the member's status before the change (`was_op`, `was_voice`, both `false` for a new
//! member) and `by`, the user whose mode change made it: GNUWorld's `theChanUser` of `OnChannelModeO`. The op and
//! the voice of a member each have an actor: the source of the **last** change of that letter among `hints` that
//! happened, of the strongest class among them. The strong class is a server, a user who held op on the channel in
//! `old`, a service's act, and a pseudo-user of a service granted `channel.mode` (in `old` or `new`); any other user
//! (a plain member) is the weak class. A weak change never takes the credit from a strong one, so a plain member's
//! redundant `+o` sent next to a real op's names the op, in either order; within a class the last wins. A change `+o` / `-o` (`+v` / `-v`) of a member happened when the member holds the letter so in `new`
//! and did not in `old` (a member new to the channel held neither); any other is skipped as if absent, whatever its
//! source, so a mode ircu3 refused (a plain member's `-o` after an op's `+o`) or one that changed nothing (`+v` on a
//! member already voiced) takes no credit. A deliberate `-o+o` changes nothing and gives no event. The source is:
//! - a mesh `ChannelMode` or `OperMode` from a user, and a P10 `MODE` or `OPMODE` (in `P10Ops`) from a user: that
//!   user, if the hint passes the guard (see "Rejected hints"); a hint that fails it is skipped as if absent;
//! - a service's `Mode` or `OpMode` act (`ServiceAct`) with a pseudo-user `by` (`Source::PseudoAct`): the
//!   pseudo-user. ircu3 applies such an act only within the member's grant, so it passes no guard;
//! - a service's act without `by` (`Source::Server`), and a P10 `MODE` or `OPMODE` from a server: `None`.
//!
//! `by` is the op's actor when the member's op changed, else the voice's: a member opped by one user and voiced by
//! another in one update names the opper, in either order. (The op is what GNUWorld's `OnChannelModeO` judges.)
//!
//! These drop earlier actors: a member's arrival in the channel drops both of its own (its status came with the join,
//! the create or the burst); a `CLEARMODE` (mesh, P10 or a service's) drops, for every member of the channel, the
//! op's when its letters hold `o` and the voice's when they hold `v` (a user's must pass its guard, see "Rejected
//! hints"); a burst whose TS is older than the channel's in `old` (a P10 `BURST`, a service's `BurstJoin` with a
//! `ts`), which takes it over, drops both for every member. A change no hint accounts for (a `Merge`, a correction
//! of a full update) has `None` too. So `by` is `None` for a server, a burst, a `CLEARMODE` and a TS takeover, as
//! GNUWorld's `theChanUser` is NULL then (`libircu/msg_B.cc` 390).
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
//!   when that holds for the killer in `old` or in `new` (the target's server as of `old`);
//! - a channel mode from a user (mesh `ChannelMode` or `OperMode`, P10 `MODE` or `OPMODE`), for the actor of a
//!   `MemberStatus`: accepted when, in `old` or `new`, the user is a member of the channel or a pseudo-user of a
//!   service member whose grant holds `channel.mode`. It asks for membership, not op: an op taken within the update
//!   is not seen in `old`, and a member's mode that ircu3 refused changed nothing, so it can label a change only when
//!   something else changed the same member's status in the same update;
//! - a `CLEARMODE` from a user (mesh `ClearMode`, P10 `CLEARMODE`; ircu3 `apply_oper::may_force`: the `OPMODE`
//!   privilege network-wide; a service member's pseudo-user needs `channel.clearmode`): accepted when that holds for
//!   the user in `old` or in `new`. A P10 server's and a service's `ClearMode` act are taken as applied.
//!
//! Limits of the approximation: a channel op taken after `old` (even one still held in `new`, such as the creator of
//! a channel made in the interval), an oper grant or service scope held only between `old` and `new`, and the
//! protections ircu3 adds (a `+k` channel service cannot be kicked or killed, a
//! service cannot kill another service's pseudo-user, the event's origin must own the actor) are not seen. So a
//! genuine kick or kill can be labelled a `Part` / `UserQuit`, and a refused one by a then-privileged actor can label
//! a removal as `Kick` / `UserKilled` with its reason and actor. That is all a wrong guess can do: which events exist,
//! and so the view, is decided by `old` and `new` alone and never by a hint.
//!
//! For member status actors in particular:
//! - a change is judged by `old` and `new`, not by its position: of two that both agree (an op's `+o` and a later
//!   refused or redundant `+o` of the same member), the later one wins; a refused `CLEARMODE` from a then-privileged
//!   user, or a `CLEARMODE` followed by a reop in the same update, can still drop an actor;
//! - a service's `BurstJoin` without `by` (a server's) is not read, so its older TS wipes no actor;
//! - a takeover of a channel created inside the same update is not detected: the TS is compared with the channel's
//!   in `old` only;
//! - `by` is one actor per member event, where GNUWorld calls `OnChannelModeO` per mode letter with each letter's
//!   setter: a voice set by another user than the op in the same update is not named.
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

mod hints;

use std::collections::{BTreeMap, BTreeSet};

use ircu3_core::rules::casefold_rfc1459;
use ircu3_core::state::{Channel, Membership, User};
use rustworld_mesh::{Event, SessionId, State};

use self::hints::{Hints, Leave, Removal};
use crate::event::NetEvent;
use crate::footprint::Footprint;
use crate::query::{GlineInfo, JupeInfo, member_absent_since_ms, member_linked};
use crate::view::{PARAM_MODES, channel_modes, umode_letters};

/// Default quit reason when no hint gives one.
pub const DEFAULT_QUIT_REASON: &str = "Quit";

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
                by: hints.status_by(key, *session, before.0 != m.op),
                was_op: before.0,
                was_voice: before.1,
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
