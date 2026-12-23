//! Tests of `derive`: the oracle property (`from_state(old).apply_all(derive(old, new, &[])) == from_state(new)`),
//! determinism, hint decoration and the output order.

#![allow(clippy::unwrap_used)]

use std::collections::{BTreeMap, BTreeSet};

use ircu3_core::event::{Event, Payload};
use ircu3_core::hlc::Stamp;
use ircu3_core::ids::{Incarnation, OriginId, ServerId};
use ircu3_core::netconfig::{NetConfig, NetMember, NetRole};
use ircu3_core::rules::casefold_rfc1459;
use ircu3_core::service::{Scope, Scopes, ServiceGrant};
use proptest::prelude::*;
use rustworld_core::derive::derive;
use rustworld_core::view::ViewUser;
use rustworld_core::{GlineInfo, JupeInfo, NetEvent, ServiceView};
use rustworld_mesh::testkit::{GLINE_FOREVER_MS, StateBuilder, sid};
use rustworld_mesh::{SessionId, State};

mod common;

use common::*;

fn user(b: StateBuilder, n: u128, nick: &str) -> StateBuilder {
    b.user(n, nick, "i", "h", "10.0.0.1")
}

/// Asserts the oracle and returns the events.
fn check(old: &State, new: &State, hints: &[Event]) -> Vec<NetEvent> {
    let events = derive(old, new, hints);
    let mut view = ServiceView::from_state(old);
    view.apply_all(&events);
    assert_eq!(view, ServiceView::from_state(new), "events: {events:#?}");
    events
}

fn pos(events: &[NetEvent], pred: impl Fn(&NetEvent) -> bool) -> usize {
    events
        .iter()
        .position(pred)
        .unwrap_or_else(|| panic!("event not found in {events:#?}"))
}

fn count(events: &[NetEvent], pred: impl Fn(&NetEvent) -> bool) -> usize {
    events.iter().filter(|e| pred(e)).count()
}

/// Equal states derive no events.
#[test]
fn empty_diff_is_empty() {
    let s = user(StateBuilder::new(), 1, "a")
        .member("#c", 1, true, false)
        .topic("#c", "t", "a")
        .build();
    assert!(derive(&s, &s, &[]).is_empty());
    assert!(derive(&State::new(), &State::new(), &[]).is_empty());
}

/// Deriving the same pair twice gives identical output.
#[test]
fn deterministic_debug_output() {
    let old = user(user(StateBuilder::new(), 1, "a"), 2, "b")
        .member("#c", 1, true, false)
        .member("#d", 2, false, false)
        .build();
    let new = user(user(StateBuilder::new(), 2, "a2"), 3, "b")
        .account(3, "acc", 1, 0)
        .member("#c", 2, false, true)
        .member("#e", 3, true, true)
        .gline("*@x.example", "r")
        .build();
    let a = format!("{:?}", derive(&old, &new, &[]));
    let b = format!("{:?}", derive(&old, &new, &[]));
    assert_eq!(a, b);
    assert!(!a.is_empty());
}

/// A kill hint turns a quit into `UserKilled` carrying the reason and the killer.
#[test]
fn kill_hint_gives_user_killed_with_reason_and_killer() {
    let old = user(user(StateBuilder::new(), 1, "Oper"), 2, "Victim")
        .oper(1, "admin")
        .member("#c", 2, false, false)
        .member("#c", 1, false, false)
        .build();
    let new = user(StateBuilder::new(), 1, "Oper")
        .oper(1, "admin")
        .member("#c", 1, false, false)
        .build();
    let hints = [hint(
        1,
        Payload::UserKill {
            session: sid(1),
            target: sid(2),
            reason: "spam".into(),
        },
    )];
    let events = check(&old, &new, &hints);
    assert_eq!(
        events,
        vec![NetEvent::UserKilled {
            session: sid(2),
            nick: "Victim".into(),
            by: Some("Oper".into()),
            reason: "spam".into(),
        }]
    );
}

/// A quit carries the reason from its hint, or the default reason without one.
#[test]
fn quit_reason_from_hint_else_default() {
    let old = user(user(StateBuilder::new(), 1, "a"), 2, "b").build();
    let new = State::new();
    let hints = [hint(
        1,
        Payload::UserQuit {
            session: sid(1),
            reason: "bye".into(),
        },
    )];
    let events = check(&old, &new, &hints);
    assert_eq!(
        events,
        vec![
            NetEvent::UserQuit {
                session: sid(1),
                nick: "a".into(),
                reason: "bye".into(),
                hinted: true,
            },
            NetEvent::UserQuit {
                session: sid(2),
                nick: "b".into(),
                reason: "Quit".into(),
                hinted: false,
            },
        ]
    );
}

/// A resume-expiry hint is reported as the quit reason.
#[test]
fn resume_expire_hint_is_a_quit_reason() {
    let old = user(StateBuilder::new(), 1, "a").build();
    let hints = [hint(
        1,
        Payload::ResumeExpire {
            session: sid(1),
            reason: "Quit: brb".into(),
        },
    )];
    let events = check(&old, &State::new(), &hints);
    assert_eq!(
        events,
        vec![NetEvent::UserQuit {
            session: sid(1),
            nick: "a".into(),
            reason: "Quit: brb".into(),
            hinted: true,
        }]
    );
}

/// Hints that match no change in the diff produce no events.
#[test]
fn orphan_hints_produce_nothing() {
    let s = user(user(StateBuilder::new(), 1, "a"), 2, "b")
        .member("#c", 1, false, false)
        .member("#c", 2, false, false)
        .build();
    let hints = [
        hint(
            1,
            Payload::UserKill {
                session: sid(1),
                target: sid(2),
                reason: "nope".into(),
            },
        ),
        hint(
            2,
            Payload::UserQuit {
                session: sid(1),
                reason: "q".into(),
            },
        ),
        hint(
            3,
            Payload::ChannelPart {
                session: sid(1),
                channel: "#c".into(),
                reason: "p".into(),
            },
        ),
        hint(
            4,
            Payload::ChannelKick {
                session: sid(1),
                channel: "#c".into(),
                target: sid(2),
                reason: "k".into(),
            },
        ),
        hint(
            5,
            Payload::ChannelTopic {
                session: sid(1),
                channel: "#c".into(),
                text: "t".into(),
            },
        ),
    ];
    assert!(derive(&s, &s, &hints).is_empty());
}

/// Kick and part hints decorate the matching removals with the actor and reason.
#[test]
fn kick_and_part_hints_decorate() {
    let old = user(user(user(StateBuilder::new(), 1, "a"), 2, "b"), 3, "c")
        .member("#C", 1, true, false)
        .member("#C", 2, false, false)
        .member("#C", 3, false, false)
        .build();
    let new = user(user(user(StateBuilder::new(), 1, "a"), 2, "b"), 3, "c")
        .member("#C", 1, true, false)
        .build();
    let hints = [
        hint(
            1,
            Payload::ChannelKick {
                session: sid(1),
                channel: "#c".into(),
                target: sid(2),
                reason: "out".into(),
            },
        ),
        hint(
            2,
            Payload::ChannelPart {
                session: sid(3),
                channel: "#C".into(),
                reason: "later".into(),
            },
        ),
    ];
    let events = check(&old, &new, &hints);
    assert_eq!(
        events,
        vec![
            NetEvent::Kick {
                channel: "#C".into(),
                target: sid(2),
                by: Some(sid(1)),
                reason: "out".into(),
            },
            NetEvent::Part {
                channel: "#C".into(),
                session: sid(3),
                reason: "later".into(),
            },
        ]
    );
    // Without hints: Parts with an empty reason.
    let events = check(&old, &new, &[]);
    assert_eq!(
        events,
        vec![
            NetEvent::Part {
                channel: "#C".into(),
                session: sid(2),
                reason: String::new(),
            },
            NetEvent::Part {
                channel: "#C".into(),
                session: sid(3),
                reason: String::new(),
            },
        ]
    );
}

/// A removal hint older than a later rejoin of the same user does not apply to the rejoin.
#[test]
fn removal_hint_before_a_rejoin_is_ignored() {
    // Kicked, rejoined, then parted: the part is what left the user out.
    let old = user(user(StateBuilder::new(), 1, "a"), 2, "b")
        .member("#c", 1, true, false)
        .member("#c", 2, false, false)
        .build();
    let new = user(user(StateBuilder::new(), 1, "a"), 2, "b")
        .member("#c", 1, true, false)
        .build();
    let hints = [
        hint(
            1,
            Payload::ChannelKick {
                session: sid(1),
                channel: "#c".into(),
                target: sid(2),
                reason: "out".into(),
            },
        ),
        hint(
            2,
            Payload::ChannelJoin {
                session: sid(2),
                channel: "#c".into(),
                key: None,
            },
        ),
        hint(
            3,
            Payload::ChannelPart {
                session: sid(2),
                channel: "#c".into(),
                reason: "fine".into(),
            },
        ),
    ];
    assert_eq!(
        check(&old, &new, &hints),
        vec![NetEvent::Part {
            channel: "#c".into(),
            session: sid(2),
            reason: "fine".into(),
        }]
    );
}

fn kick(seq: u64, kicker: u128, channel: &str, target: u128, reason: &str) -> Event {
    hint(
        seq,
        Payload::ChannelKick {
            session: sid(kicker),
            channel: channel.into(),
            target: sid(target),
            reason: reason.into(),
        },
    )
}

fn kill(seq: u64, killer: u128, target: u128, reason: &str) -> Event {
    hint(
        seq,
        Payload::UserKill {
            session: sid(killer),
            target: sid(target),
            reason: reason.into(),
        },
    )
}

/// Server 9 as a service member whose grant holds `scopes`, in an otherwise default network config.
fn service_netconfig(scopes: &[Scope]) -> NetConfig {
    let mut c = netconfig(1);
    c.members = vec![NetMember {
        id: ServerId(9),
        name: "svc".into(),
        role: NetRole::Service,
        votes: 0,
        address: None,
        cert_sha256: vec!["0".repeat(64)],
        key_sha256: Vec::new(),
        client_address: None,
    }];
    c.services = vec![ServiceGrant {
        member: "svc".into(),
        scopes: Scopes::of(scopes),
        nicks: vec!["*".into()],
        max_pseudo_users: 4,
        umodes: String::new(),
        gline_max_ms: 0,
        oper_classes: Vec::new(),
    }];
    c
}

/// Makes user `n` a pseudo-user of the service member (server 9).
fn own_by_service(state: &mut State, n: u128) {
    state.users.get_mut(&sid(n)).unwrap().owner = OriginId {
        server: ServerId(9),
        incarnation: Incarnation(1),
    };
}

/// A kick hint from a non-op was rejected by the network, so the removal is reported as the part it was.
#[test]
fn rejected_non_op_kick_then_part_gives_the_part() {
    // 1 is a member without op, 9 is no user at all: both kicks were refused by ircu3, so 2's part is what removed it.
    let old = user(user(user(StateBuilder::new(), 1, "a"), 2, "b"), 3, "c")
        .member("#c", 1, false, true)
        .member("#c", 2, false, false)
        .member("#c", 3, true, false)
        .build();
    let new = user(user(user(StateBuilder::new(), 1, "a"), 2, "b"), 3, "c")
        .member("#c", 1, false, true)
        .member("#c", 3, true, false)
        .build();
    let part = hint(
        3,
        Payload::ChannelPart {
            session: sid(2),
            channel: "#C".into(),
            reason: "bye".into(),
        },
    );
    let hints = [kick(1, 1, "#c", 2, "out"), kick(2, 9, "#c", 2, "out"), part];
    assert_eq!(
        check(&old, &new, &hints),
        vec![NetEvent::Part {
            channel: "#c".into(),
            session: sid(2),
            reason: "bye".into(),
        }]
    );
    // An op of another channel only is no op here.
    let other = user(user(user(StateBuilder::new(), 1, "a"), 2, "b"), 3, "c")
        .member("#c", 1, false, false)
        .member("#c", 2, false, false)
        .member("#d", 1, true, false)
        .member("#d", 3, true, false)
        .build();
    let other_new = user(user(user(StateBuilder::new(), 1, "a"), 2, "b"), 3, "c")
        .member("#c", 1, false, false)
        .member("#d", 1, true, false)
        .member("#d", 3, true, false)
        .build();
    assert_eq!(
        check(&other, &other_new, &[kick(1, 1, "#c", 2, "out")]),
        vec![NetEvent::Part {
            channel: "#c".into(),
            session: sid(2),
            reason: String::new(),
        }]
    );
}

/// A kick hint is honoured when the kicker is an oper or a service with the matching grant.
#[test]
fn kick_by_an_oper_or_a_granted_service_is_accepted() {
    let base = || {
        user(user(user(StateBuilder::new(), 1, "a"), 2, "b"), 3, "svc")
            .oper(1, "helper")
            .member("#c", 3, false, false)
            .netconfig(service_netconfig(&[Scope::ChannelKick]))
    };
    let mut old = base().member("#c", 2, false, false).build();
    let mut new = base().build();
    own_by_service(&mut old, 3);
    own_by_service(&mut new, 3);
    let kicked = |by: u128| NetEvent::Kick {
        channel: "#c".into(),
        target: sid(2),
        by: Some(sid(by)),
        reason: "out".into(),
    };
    // An oper that is no member (it may have opped itself with OPMODE in between).
    assert_eq!(
        check(&old, &new, &[kick(1, 1, "#c", 2, "out")]),
        vec![kicked(1)]
    );
    // A pseudo-user of a service granted `channel.kick`, not an op.
    assert_eq!(
        check(&old, &new, &[kick(1, 3, "#c", 2, "out")]),
        vec![kicked(3)]
    );
    // Without the grant, the service's pseudo-user kicks as an ordinary user: it needs op.
    for s in [&mut old, &mut new] {
        s.network = Some(service_netconfig(&[Scope::UserKill]));
    }
    assert_eq!(
        check(&old, &new, &[kick(1, 3, "#c", 2, "out")]),
        vec![NetEvent::Part {
            channel: "#c".into(),
            session: sid(2),
            reason: String::new(),
        }]
    );
}

/// A kill hint from a non-oper is ignored and the removal stays a plain quit.
#[test]
fn non_oper_kill_hint_gives_user_quit() {
    let old = user(user(StateBuilder::new(), 1, "a"), 2, "b").build();
    let new = user(StateBuilder::new(), 1, "a").build();
    // Only a quit hint makes it a real quit; the refused kill leaves the hintless default.
    let quit = |reason: &str| {
        vec![NetEvent::UserQuit {
            session: sid(2),
            nick: "b".into(),
            reason: reason.into(),
            hinted: reason != "Quit",
        }]
    };
    assert_eq!(check(&old, &new, &[kill(1, 1, 2, "spam")]), quit("Quit"));
    // A refused kill does not hide the quit that removed the user.
    let bye = hint(
        2,
        Payload::UserQuit {
            session: sid(2),
            reason: "bye".into(),
        },
    );
    assert_eq!(
        check(&old, &new, &[kill(1, 1, 2, "spam"), bye.clone()]),
        quit("bye")
    );
    // An unknown killer is refused too.
    assert_eq!(check(&old, &new, &[kill(1, 7, 2, "spam")]), quit("Quit"));
    // An oper whose class lacks KILL (the default `helper`) is refused.
    let helper_old = user(user(StateBuilder::new(), 1, "a"), 2, "b")
        .oper(1, "helper")
        .build();
    let helper_new = user(StateBuilder::new(), 1, "a").oper(1, "helper").build();
    assert_eq!(
        check(&helper_old, &helper_new, &[kill(1, 1, 2, "spam"), bye]),
        quit("bye")
    );
}

/// A kill hint is honoured when the killer is an oper in the new state or a service with the matching grant.
#[test]
fn kill_by_an_oper_of_new_or_a_granted_service_is_accepted() {
    let killed = |by: &str| {
        vec![NetEvent::UserKilled {
            session: sid(2),
            nick: "b".into(),
            by: Some(by.into()),
            reason: "spam".into(),
        }]
    };
    // Opered in between: the grant is in `new` only.
    let old = user(user(StateBuilder::new(), 1, "a"), 2, "b").build();
    let new = user(StateBuilder::new(), 1, "a").oper(1, "admin").build();
    assert_eq!(
        check(&old, &new, &[kill(1, 1, 2, "spam")])[..1],
        killed("a")[..]
    );
    // A pseudo-user of a service granted `user.kill`.
    let svc = |scopes: &[Scope]| {
        let mut old = user(user(StateBuilder::new(), 3, "svc"), 2, "b")
            .netconfig(service_netconfig(scopes))
            .build();
        let mut new = user(StateBuilder::new(), 3, "svc")
            .netconfig(service_netconfig(scopes))
            .build();
        own_by_service(&mut old, 3);
        own_by_service(&mut new, 3);
        (old, new)
    };
    let (old, new) = svc(&[Scope::UserKill]);
    assert_eq!(check(&old, &new, &[kill(1, 3, 2, "spam")]), killed("svc"));
    let (old, new) = svc(&[Scope::ChannelKick]);
    assert_eq!(
        check(&old, &new, &[kill(1, 3, 2, "spam")]),
        vec![NetEvent::UserQuit {
            session: sid(2),
            nick: "b".into(),
            reason: "Quit".into(),
            hinted: false,
        }]
    );
}

/// A quit is emitted before a connect that takes the quitting user's nick.
#[test]
fn quit_before_connect_taking_the_nick() {
    let old = user(StateBuilder::new(), 1, "Nick").build();
    let new = user(StateBuilder::new(), 2, "Nick").build();
    let events = check(&old, &new, &[]);
    let quit = pos(&events, |e| matches!(e, NetEvent::UserQuit { .. }));
    let connect = pos(&events, |e| matches!(e, NetEvent::UserConnected { .. }));
    assert!(quit < connect, "{events:#?}");
}

/// A nick change is emitted before a connect that takes the old nick.
#[test]
fn nick_change_before_connect_taking_the_old_nick() {
    let old = user(StateBuilder::new(), 1, "Nick").build();
    let new = user(user(StateBuilder::new(), 1, "Other"), 2, "Nick").build();
    let events = check(&old, &new, &[]);
    assert_eq!(
        events,
        vec![
            NetEvent::NickChange {
                session: sid(1),
                old: "Nick".into(),
                new: "Other".into(),
            },
            NetEvent::UserConnected {
                session: sid(2),
                nick: "Nick".into(),
                kind: rustworld_core::ConnectKind::Burst,
            },
        ]
    );
}

/// Rename events are ordered so no two users hold the same nick at once.
#[test]
fn nick_changes_never_collide() {
    // 2 takes 1's nick while 1 takes a fresh one: 1 must rename first even though 2 sorts after it... and the chain
    // 1 <- 2 <- 3 must run 1, 2, 3.
    let old = user(user(user(StateBuilder::new(), 1, "x"), 2, "y"), 3, "z").build();
    let new = user(user(user(StateBuilder::new(), 1, "w"), 2, "x"), 3, "y").build();
    let events = check(&old, &new, &[]);
    let order: Vec<_> = events
        .iter()
        .map(|e| match e {
            NetEvent::NickChange { session, .. } => *session,
            other => panic!("unexpected {other:?}"),
        })
        .collect();
    assert_eq!(order, vec![sid(1), sid(2), sid(3)]);

    // Reverse chain: 3 takes 2's nick, 2 takes 1's, 1 takes a fresh one: must run 1, 2, 3 too, never 3 first.
    let old = user(user(user(StateBuilder::new(), 3, "x"), 2, "y"), 1, "z").build();
    let new = user(user(user(StateBuilder::new(), 3, "y"), 2, "z"), 1, "w").build();
    let events = check(&old, &new, &[]);
    let order: Vec<_> = events
        .iter()
        .map(|e| match e {
            NetEvent::NickChange { session, .. } => *session,
            other => panic!("unexpected {other:?}"),
        })
        .collect();
    assert_eq!(order, vec![sid(1), sid(2), sid(3)]);
}

/// A swap of nicks that cannot be ordered without a collision falls back to session order.
#[test]
fn nick_swap_falls_back_to_session_order() {
    let old = user(user(StateBuilder::new(), 1, "a"), 2, "b").build();
    let new = user(user(StateBuilder::new(), 1, "b"), 2, "a").build();
    let events = check(&old, &new, &[]);
    assert_eq!(events.len(), 2);
    assert!(matches!(events[0], NetEvent::NickChange { session, .. } if session == sid(1)));
    assert!(matches!(events[1], NetEvent::NickChange { session, .. } if session == sid(2)));
}

/// In one channel, a part is emitted before a join.
#[test]
fn part_before_join_in_same_channel() {
    let old = user(user(StateBuilder::new(), 1, "a"), 2, "b")
        .member("#c", 2, false, false)
        .build();
    let new = user(user(StateBuilder::new(), 1, "a"), 2, "b")
        .member("#c", 1, false, false)
        .build();
    let events = check(&old, &new, &[]);
    let part = pos(&events, |e| matches!(e, NetEvent::Part { .. }));
    let join = pos(&events, |e| matches!(e, NetEvent::Join { .. }));
    assert!(part < join, "{events:#?}");
}

/// A channel is created before its first join and status events.
#[test]
fn channel_created_before_join_and_status() {
    let old = user(StateBuilder::new(), 1, "a").build();
    let new = user(StateBuilder::new(), 1, "a")
        .member("#New", 1, true, true)
        .build();
    let events = check(&old, &new, &[]);
    assert_eq!(
        events,
        vec![
            NetEvent::ChannelCreated {
                channel: "#New".into(),
            },
            NetEvent::Join {
                channel: "#New".into(),
                session: sid(1),
                kind: rustworld_core::JoinKind::Burst,
            },
            NetEvent::MemberStatus {
                channel: "#New".into(),
                session: sid(1),
                op: true,
                voice: true,
                by: None,
                was_op: false,
                was_voice: false,
            },
        ]
    );
}

/// A destroyed channel is reported last, after the parts, and users who quit get no part.
#[test]
fn channel_destroyed_last_with_parts_but_no_parts_for_quits() {
    let old = user(user(StateBuilder::new(), 1, "a"), 2, "b")
        .member("#c", 1, true, false)
        .member("#c", 2, false, false)
        .topic("#c", "t", "a")
        .ban("#c", "*!*@x", "a")
        .build();
    let new = user(StateBuilder::new(), 1, "a").build();
    let hints = [hint(
        1,
        Payload::ChannelPart {
            session: sid(1),
            channel: "#c".into(),
            reason: "gone".into(),
        },
    )];
    let events = check(&old, &new, &hints);
    assert_eq!(
        events,
        vec![
            NetEvent::UserQuit {
                session: sid(2),
                nick: "b".into(),
                reason: "Quit".into(),
                hinted: false,
            },
            NetEvent::Part {
                channel: "#c".into(),
                session: sid(1),
                reason: "gone".into(),
            },
            NetEvent::ChannelDestroyed {
                channel: "#c".into(),
            },
        ]
    );
}

/// A new user gets its field events first, then its channel memberships.
#[test]
fn new_user_gets_field_events_then_memberships() {
    let mut new = user(StateBuilder::new(), 1, "a")
        .account(1, "acct", 5, 0)
        .umodes(1, "+wx")
        .oper(1, "admin")
        .hydra(1, attach(1), &[(attach(2), true)])
        .member("#c", 1, false, true)
        .build();
    new.users.get_mut(&sid(1)).unwrap().invisible = true;
    let events = check(&State::new(), &new, &[]);
    assert_eq!(
        events,
        vec![
            NetEvent::UserConnected {
                session: sid(1),
                nick: "a".into(),
                kind: rustworld_core::ConnectKind::Burst,
            },
            NetEvent::AccountChange {
                session: sid(1),
                account: Some("acct".into()),
            },
            NetEvent::UserModeChange {
                session: sid(1),
                added: "iwx".into(),
                removed: String::new(),
            },
            NetEvent::OperChange {
                session: sid(1),
                oper: true,
            },
            NetEvent::HydraChange { session: sid(1) },
            NetEvent::ChannelCreated {
                channel: "#c".into(),
            },
            NetEvent::Join {
                channel: "#c".into(),
                session: sid(1),
                kind: rustworld_core::JoinKind::Burst,
            },
            NetEvent::MemberStatus {
                channel: "#c".into(),
                session: sid(1),
                op: false,
                voice: true,
                by: None,
                was_op: false,
                was_voice: false,
            },
        ]
    );
}

fn is_hydra(e: &NetEvent) -> bool {
    matches!(e, NetEvent::HydraChange { .. })
}

/// A hydra change is reported once per flip of the active server and never for standbys.
#[test]
fn hydra_change_once_per_flip_never_for_standbys() {
    let base = || user(StateBuilder::new(), 1, "a").account(1, "acct", 5, 0);
    let none = base().build();
    let one = base().hydra(1, attach(1), &[]).build();
    let two = base()
        .hydra(1, attach(1), &[(attach(2), true), (attach(3), false)])
        .build();
    let promoted = base().hydra(1, attach(2), &[(attach(1), false)]).build();

    assert_eq!(count(&check(&none, &one, &[]), is_hydra), 1);
    assert_eq!(count(&check(&one, &none, &[]), is_hydra), 1);
    assert_eq!(count(&check(&none, &two, &[]), is_hydra), 1);
    assert!(check(&one, &two, &[]).is_empty());
    assert!(check(&two, &one, &[]).is_empty());
    assert!(check(&two, &promoted, &[]).is_empty());
    // A new user with Hydra: exactly once.
    assert_eq!(count(&check(&State::new(), &two, &[]), is_hydra), 1);
}

/// The invisible flag is diffed as user mode `i`.
#[test]
fn invisible_is_diffed_as_mode_i() {
    let old = user(StateBuilder::new(), 1, "a").umodes(1, "+w").build();
    let mut new = old.clone();
    new.users.get_mut(&sid(1)).unwrap().invisible = true;
    assert_eq!(
        check(&old, &new, &[]),
        vec![NetEvent::UserModeChange {
            session: sid(1),
            added: "i".into(),
            removed: String::new(),
        }]
    );
    assert_eq!(
        check(&new, &old, &[]),
        vec![NetEvent::UserModeChange {
            session: sid(1),
            added: String::new(),
            removed: "i".into(),
        }]
    );
}

/// A change of only the topic setter or time emits no event.
#[test]
fn topic_setter_only_change_emits_nothing() {
    let old = user(StateBuilder::new(), 1, "a")
        .member("#c", 1, false, false)
        .topic("#c", "hello", "a")
        .build();
    let mut new = user(StateBuilder::new(), 1, "a")
        .member("#c", 1, false, false)
        .topic("#c", "hello", "b")
        .build();
    new.channels
        .get_mut("#c")
        .unwrap()
        .topic
        .as_mut()
        .unwrap()
        .set_at = Stamp {
        wall_ms: 5,
        ..Stamp::ZERO
    };
    assert!(check(&old, &new, &[]).is_empty());

    let changed = user(StateBuilder::new(), 1, "a")
        .member("#c", 1, false, false)
        .topic("#c", "bye", "b")
        .build();
    assert_eq!(
        check(&old, &changed, &[]),
        vec![NetEvent::TopicChange {
            channel: "#c".into(),
            topic: Some("bye".into()),
            by: Some("b".into()),
        }]
    );
}

/// Channel mode changes are encoded as mode strings with their parameters.
#[test]
fn channel_mode_change_encoding() {
    let mut old = user(StateBuilder::new(), 1, "a")
        .member("#c", 1, false, false)
        .build();
    {
        let m = &mut old.channels.get_mut("#c").unwrap().modes;
        m.no_external = true;
        m.moderated = true;
        m.key = Some("k1".into());
        m.limit = Some(5);
    }
    let mut new = old.clone();
    {
        let m = &mut new.channels.get_mut("#c").unwrap().modes;
        m.moderated = false;
        m.topic_ops = true;
        m.key = Some("k2".into());
        m.limit = Some(5);
        m.registered = true;
    }
    assert_eq!(
        check(&old, &new, &[]),
        vec![NetEvent::ChannelModeChange {
            channel: "#c".into(),
            added: "Rkt".into(),
            removed: "m".into(),
            args: vec!["k2".into()],
        }]
    );
}

/// Bans are diffed by key and reported by mask.
#[test]
fn bans_diff_by_key_and_emit_mask() {
    let old = user(StateBuilder::new(), 1, "a")
        .member("#c", 1, false, false)
        .ban("#c", "*!*@Bad", "a")
        .ban("#c", "*!*@gone", "a")
        .build();
    let new = user(StateBuilder::new(), 1, "a")
        .member("#c", 1, false, false)
        .ban("#c", "*!*@BAD", "a")
        .ban("#c", "*!*@new", "a")
        .build();
    assert_eq!(
        check(&old, &new, &[]),
        vec![
            NetEvent::BanRemoved {
                channel: "#c".into(),
                mask: "*!*@Bad".into(),
            },
            NetEvent::BanRemoved {
                channel: "#c".into(),
                mask: "*!*@gone".into(),
            },
            NetEvent::BanAdded {
                channel: "#c".into(),
                mask: "*!*@BAD".into(),
            },
            NetEvent::BanAdded {
                channel: "#c".into(),
                mask: "*!*@new".into(),
            },
        ]
    );
}

/// Network-wide lists and the net config are diffed.
#[test]
fn network_lists_and_netconfig() {
    let mut old = StateBuilder::new()
        .gline("*@old.example", "r")
        .netconfig(netconfig(1))
        .build();
    let j = jupe("Old.Server");
    old.jupes.insert(j.key(), j);
    let mut new = StateBuilder::new()
        .gline("*@new.example", "r")
        .netconfig(netconfig(2))
        .build();
    let j = jupe("New.Server");
    new.jupes.insert(j.key(), j);
    assert_eq!(
        check(&old, &new, &[]),
        vec![
            NetEvent::NetConfigChanged { version: 2 },
            NetEvent::GlineRemoved {
                mask: "*@old.example".into(),
            },
            NetEvent::GlineAdded {
                mask: "*@new.example".into(),
                info: gline_info("*@new.example", "r", true),
            },
            NetEvent::JupeRemoved {
                mask: "old.server".into(),
            },
            NetEvent::JupeAdded {
                mask: "new.server".into(),
                info: jupe_info("New.Server", "r", true),
            },
        ]
    );
}

/// The `GlineInfo` of a testkit G-line (`StateBuilder::gline`: never expires, set by `testkit`).
fn gline_info(mask: &str, reason: &str, active: bool) -> GlineInfo {
    GlineInfo {
        mask: mask.into(),
        reason: reason.into(),
        set_by: "testkit".into(),
        expire_ms: GLINE_FOREVER_MS,
        lifetime_ms: GLINE_FOREVER_MS,
        active,
    }
}

/// `GlineAdded` carries the whole record, under its state key.
#[test]
fn gline_added_carries_the_full_record() {
    let old = State::new();
    let mut new = StateBuilder::new().gline("*@Bad.Example", "spam").build();
    {
        let mut g = new.glines.get_mut("*@bad.example").unwrap();
        g.expire_ms = 1_000;
        g.lifetime_ms = 2_000;
        g.set_by = "oper".into();
    }
    assert_eq!(
        check(&old, &new, &[]),
        vec![NetEvent::GlineAdded {
            mask: "*@bad.example".into(),
            info: GlineInfo {
                mask: "*@Bad.Example".into(),
                reason: "spam".into(),
                set_by: "oper".into(),
                expire_ms: 1_000,
                lifetime_ms: 2_000,
                active: true,
            },
        }]
    );
}

/// A G-line deactivated (kept in state until its lifetime ends) or given a new reason or expiry is a `GlineChanged`
/// with the new record; dropping the record is a `GlineRemoved`.
#[test]
fn gline_changes_and_removal() {
    let old = StateBuilder::new().gline("*@bad.example", "spam").build();

    let mut inactive = old.clone();
    inactive.glines.get_mut("*@bad.example").unwrap().active = false;
    assert_eq!(
        check(&old, &inactive, &[]),
        vec![NetEvent::GlineChanged {
            info: gline_info("*@bad.example", "spam", false),
        }]
    );

    let mut changed = old.clone();
    {
        let mut g = changed.glines.get_mut("*@bad.example").unwrap();
        g.reason = "flood".into();
        g.expire_ms = 5;
    }
    let mut info = gline_info("*@bad.example", "flood", true);
    info.expire_ms = 5;
    assert_eq!(
        check(&old, &changed, &[]),
        vec![NetEvent::GlineChanged { info }]
    );

    // A last-modified stamp alone is not part of the record modules see.
    let mut touched = old.clone();
    touched.glines.get_mut("*@bad.example").unwrap().lastmod = Stamp {
        wall_ms: 9,
        ..Stamp::ZERO
    };
    assert!(check(&old, &touched, &[]).is_empty());

    assert_eq!(
        check(&inactive, &State::new(), &[]),
        vec![NetEvent::GlineRemoved {
            mask: "*@bad.example".into(),
        }]
    );
}

/// Realname, channel and CIDR G-lines change like any other: each is a `GlineChanged` with its new record, in state key
/// order, and the masks keep the form they were set with.
#[test]
fn gline_changes_of_every_mask_kind() {
    let old = StateBuilder::new()
        .gline("$RSpam*Bot", "bots")
        .gline("#Warez", "no warez")
        .gline("x@1.2.3.0/24", "drones")
        .build();
    assert_eq!(old.glines.len(), 3);
    // The state key is the casefolded mask.
    let key = |mask: &str| {
        let key = casefold_rfc1459(mask);
        assert!(old.glines.contains_key(&key), "{mask}");
        key
    };
    let (realname, channel, cidr) = (key("$RSpam*Bot"), key("#Warez"), key("x@1.2.3.0/24"));
    let mut new = old.clone();
    new.glines.get_mut(&realname).unwrap().active = false;
    new.glines.get_mut(&channel).unwrap().reason = "still no warez".into();
    new.glines.get_mut(&cidr).unwrap().expire_ms = 9_000;

    let mut expected = BTreeMap::new();
    expected.insert(realname, gline_info("$RSpam*Bot", "bots", false));
    expected.insert(channel, gline_info("#Warez", "still no warez", true));
    let mut info = gline_info("x@1.2.3.0/24", "drones", true);
    info.expire_ms = 9_000;
    expected.insert(cidr, info);
    let expected: Vec<NetEvent> = expected
        .into_values()
        .map(|info| NetEvent::GlineChanged { info })
        .collect();
    assert_eq!(check(&old, &new, &[]), expected);
}

fn jupe_info(server: &str, reason: &str, active: bool) -> JupeInfo {
    JupeInfo {
        server: server.into(),
        reason: reason.into(),
        expire_ms: u64::MAX,
        active,
        set_by: "o".into(),
    }
}

/// A jupe deactivated (kept until it expires) or given a new reason or expiry is a `JupeChanged` with the new
/// record; dropping the record is a `JupeRemoved`.
#[test]
fn jupe_changes_and_removal() {
    let mut old = State::new();
    let j = jupe("Fake.Server");
    old.jupes.insert(j.key(), j);

    let mut inactive = old.clone();
    inactive.jupes.get_mut("fake.server").unwrap().active = false;
    assert_eq!(
        check(&old, &inactive, &[]),
        vec![NetEvent::JupeChanged {
            info: jupe_info("Fake.Server", "r", false),
        }]
    );

    let mut changed = old.clone();
    let j = changed.jupes.get_mut("fake.server").unwrap();
    j.reason = "gone".into();
    j.expire_ms = 5;
    let mut info = jupe_info("Fake.Server", "gone", true);
    info.expire_ms = 5;
    assert_eq!(
        check(&old, &changed, &[]),
        vec![NetEvent::JupeChanged { info }]
    );

    // A last-modified stamp alone is not part of the record modules see.
    let mut touched = old.clone();
    touched.jupes.get_mut("fake.server").unwrap().lastmod = wall(9);
    assert!(check(&old, &touched, &[]).is_empty());

    assert_eq!(
        check(&inactive, &State::new(), &[]),
        vec![NetEvent::JupeRemoved {
            mask: "fake.server".into(),
        }]
    );
}

fn member(id: u32, name: &str, role: NetRole) -> NetMember {
    NetMember {
        id: ServerId(id),
        name: name.into(),
        role,
        votes: u16::from(role != NetRole::Service),
        address: None,
        cert_sha256: vec!["0".repeat(64)],
        key_sha256: Vec::new(),
        client_address: None,
    }
}

/// A network of hub 1, leaf 2 and service 3 (RustWorld's own member, which always sees itself on its side).
fn mesh_config(version: u64) -> NetConfig {
    let mut c = netconfig(version);
    c.members = vec![
        member(1, "hub.example", NetRole::Hub),
        member(2, "leaf.example", NetRole::Leaf),
        member(3, "services.example", NetRole::Service),
    ];
    c
}

fn wall(ms: u64) -> Stamp {
    Stamp {
        wall_ms: ms,
        ..Stamp::ZERO
    }
}

/// `state` after a partition to `side`, the others away since `since`.
fn partitioned(state: &State, side: &[u32], since: u64) -> State {
    let mut s = state.clone();
    s.side = Some(side.iter().map(|id| ServerId(*id)).collect());
    for m in &s.network.as_ref().unwrap().members {
        if !side.contains(&m.id.0) {
            // ircu3 keeps the earlier mark of a server already away.
            s.absent_since.entry(m.id).or_insert(wall(since));
        }
    }
    s
}

/// A member leaving the side splits (once, with the time it left); its return links it again. Unchanged link states,
/// and RustWorld's own member (always on its side), yield nothing.
#[test]
fn members_split_and_link() {
    let whole = StateBuilder::new().netconfig(mesh_config(1)).build();
    let split = partitioned(&whole, &[1, 3], 5_000);
    assert_eq!(
        check(&whole, &split, &[]),
        vec![NetEvent::ServerSplit {
            name: "leaf.example".into(),
            since_ms: Some(5_000),
        }]
    );
    assert!(check(&split, &split, &[]).is_empty());
    // Still away, with another server going too: only the newly away one splits.
    let smaller = partitioned(&split, &[3], 6_000);
    assert_eq!(
        check(&split, &smaller, &[]),
        vec![NetEvent::ServerSplit {
            name: "hub.example".into(),
            since_ms: Some(6_000),
        }]
    );

    // A merge brings it back: the side is the whole network again and the absence is cleared.
    let mut merged = split.clone();
    merged.side = Some([1, 2, 3].into_iter().map(ServerId).collect());
    merged.absent_since.clear();
    assert_eq!(
        check(&split, &merged, &[]),
        vec![NetEvent::ServerLinked {
            name: "leaf.example".into(),
        }]
    );
    // Our own member (3) is never outside the side we see, so no event ever names it.
    for (a, b) in [(&whole, &split), (&split, &merged)] {
        assert!(derive(a, b, &[]).iter().all(|e| !matches!(
            e,
            NetEvent::ServerSplit { name, .. } | NetEvent::ServerLinked { name }
                if name == "services.example"
        )));
    }
}

/// Config changes alone: a member added while linked, or removed, yields no link event (`NetConfigChanged` covers it);
/// a member added while outside the side is split.
#[test]
fn member_config_changes() {
    let mut small = netconfig(1);
    small.members = vec![
        member(1, "hub.example", NetRole::Hub),
        member(3, "services.example", NetRole::Service),
    ];
    let before = StateBuilder::new().netconfig(small).build();
    let grown = StateBuilder::new().netconfig(mesh_config(2)).build();
    assert_eq!(
        check(&before, &grown, &[]),
        vec![NetEvent::NetConfigChanged { version: 2 }]
    );

    // Removing a split member from the config.
    let split = partitioned(&grown, &[1, 3], 7);
    let mut shrunk = split.clone();
    let mut c = mesh_config(3);
    c.members.retain(|m| m.id != ServerId(2));
    shrunk.network = Some(c);
    assert_eq!(
        check(&split, &shrunk, &[]),
        vec![NetEvent::NetConfigChanged { version: 3 }]
    );

    // Adding a member while partitioned away from it.
    let before = partitioned(&before, &[1, 3], 7);
    let mut grown_split = before.clone();
    grown_split.network = Some(mesh_config(2));
    assert_eq!(
        check(&before, &grown_split, &[]),
        vec![
            NetEvent::NetConfigChanged { version: 2 },
            NetEvent::ServerSplit {
                name: "leaf.example".into(),
                since_ms: None,
            },
        ]
    );
}

/// Case-only (RFC 1459) partner of each `NICKS` entry, if the pool has one.
const CASE_PARTNER: [Option<usize>; 10] = [
    Some(1),
    Some(0),
    Some(3),
    Some(2),
    None,
    None,
    Some(7),
    Some(6),
    None,
    None,
];

/// The non-identity permutations of two and three users.
const PERMS_2: [[usize; 2]; 1] = [[1, 0]];
const PERMS_3: [[usize; 3]; 5] = [[1, 0, 2], [0, 2, 1], [2, 1, 0], [1, 2, 0], [2, 0, 1]];

/// (old, new) specs where two or three users of `old` permute their nicks in `new`, each new nick optionally replaced
/// by its case-only partner. Half the time the rest of `new` is also mutated (quits, connects, channel changes).
fn swap_pair() -> impl Strategy<Value = (Spec, Spec)> {
    (
        spec(),
        spec(),
        2usize..=3,
        0usize..5,
        proptest::collection::vec(any::<bool>(), 3),
        any::<bool>(),
        proptest::collection::vec(any::<u8>(), 1..64),
    )
        .prop_map(|(mut old, fresh, k, perm, flips, more, choices)| {
            // Keep the users `build` keeps, then make sure there are at least `k`.
            let mut taken = BTreeSet::new();
            old.users
                .retain(|_, u| taken.insert(casefold_rfc1459(NICKS[u.nick])));
            let mut id = 1u128;
            while old.users.len() < k {
                while old.users.contains_key(&id) {
                    id += 1;
                }
                let nick = (0..NICKS.len())
                    .find(|n| !taken.contains(&casefold_rfc1459(NICKS[*n])))
                    .unwrap();
                taken.insert(casefold_rfc1459(NICKS[nick]));
                old.users.insert(
                    id,
                    UserSpec {
                        nick,
                        account: None,
                        umodes: 0,
                        invisible: false,
                        oper: false,
                        hydra: None,
                    },
                );
            }
            let ids: Vec<u128> = old.users.keys().copied().take(k).collect();
            let perm: Vec<usize> = if k == 2 {
                PERMS_2[0].to_vec()
            } else {
                PERMS_3[perm].to_vec()
            };
            let mut new = old.clone();
            for (j, id) in ids.iter().enumerate() {
                let src = old.users[&ids[perm[j]]].nick;
                let nick = if flips[j] {
                    CASE_PARTNER[src].unwrap_or(src)
                } else {
                    src
                };
                new.users.get_mut(id).unwrap().nick = nick;
            }
            if more {
                // Mutating `new` against itself keeps the swap but may quit, connect or change other users.
                let mut fresh = fresh;
                for id in &ids {
                    fresh.users.remove(id);
                }
                new = mutate(&new, &fresh, &choices);
                if new.netconfig.is_none() {
                    new.netconfig = old.netconfig;
                }
            }
            (old, new)
        })
}

/// Strips what hints decorate: `Kick` becomes `Part`, `UserKilled` becomes `UserQuit`, and reasons, kickers, killers
/// and topic setters are blanked, and every join kind is `Burst`.
fn normalise(events: &[NetEvent]) -> Vec<NetEvent> {
    events
        .iter()
        .cloned()
        .map(|e| match e {
            NetEvent::Kick {
                channel, target, ..
            }
            | NetEvent::Part {
                channel,
                session: target,
                ..
            } => NetEvent::Part {
                channel,
                session: target,
                reason: String::new(),
            },
            NetEvent::UserKilled { session, nick, .. }
            | NetEvent::UserQuit { session, nick, .. } => NetEvent::UserQuit {
                session,
                nick,
                reason: String::new(),
                hinted: false,
            },
            NetEvent::TopicChange { channel, topic, .. } => NetEvent::TopicChange {
                channel,
                topic,
                by: None,
            },
            NetEvent::Join {
                channel, session, ..
            } => NetEvent::Join {
                channel,
                session,
                kind: rustworld_core::JoinKind::Burst,
            },
            other => other,
        })
        .collect()
}

/// Whether `new` → `old` is a transition ircu3 can make: a network config, once applied, is never dropped.
fn reversible(old: &State, new: &State) -> bool {
    old.network.is_some() || new.network.is_none()
}

/// The oracle in both directions (the way back only when [`reversible`]).
fn inverse(old: &State, new: &State) -> Result<(), TestCaseError> {
    let events = derive(old, new, &[]);
    let mut view = ServiceView::from_state(old);
    view.apply_all(&events);
    prop_assert_eq!(view, ServiceView::from_state(new), "events: {:#?}", events);
    if !reversible(old, new) {
        return Ok(());
    }
    let back = derive(new, old, &[]);
    let mut view = ServiceView::from_state(new);
    view.apply_all(&back);
    prop_assert_eq!(view, ServiceView::from_state(old), "events: {:#?}", back);
    Ok(())
}

/// Whether a session other than `session` holds `nick` (casefolded) in `view`.
fn held_by_other(view: &ServiceView, session: SessionId, nick: &str) -> bool {
    let folded = casefold_rfc1459(nick);
    view.users
        .iter()
        .any(|(s, u)| *s != session && casefold_rfc1459(&u.nick) == folded)
}

/// Rank of a channel event in the per-channel order, with its casefolded channel.
fn channel_rank(e: &NetEvent) -> Option<(String, u8)> {
    let (channel, rank) = match e {
        NetEvent::ChannelCreated { channel } => (channel, 0),
        NetEvent::Part { channel, .. } | NetEvent::Kick { channel, .. } => (channel, 1),
        NetEvent::Join { channel, .. } => (channel, 2),
        NetEvent::MemberStatus { channel, .. } => (channel, 3),
        NetEvent::ChannelModeChange { channel, .. } => (channel, 4),
        NetEvent::BanRemoved { channel, .. } => (channel, 5),
        NetEvent::BanAdded { channel, .. } => (channel, 6),
        NetEvent::TopicChange { channel, .. } => (channel, 7),
        NetEvent::ChannelDestroyed { channel } => (channel, 8),
        _ => return None,
    };
    Some((casefold_rfc1459(channel), rank))
}

/// The session of a per-user field event (the ones that follow a `UserConnected`), but `HydraChange`.
fn field_session(e: &NetEvent) -> Option<SessionId> {
    match e {
        NetEvent::AccountChange { session, .. }
        | NetEvent::UserModeChange { session, .. }
        | NetEvent::OperChange { session, .. } => Some(*session),
        _ => None,
    }
}

/// Minimality and order of `derive(old, new, &[])`, applied one event at a time:
/// - every event changes the view, but `HydraChange` (a toggle), checked separately: at most once per session, and
///   it leaves the session's Hydra presence as in `new`. Field events right after a `UserConnected` of their session
///   change the defaults it inserted;
/// - every `UserQuit` / `UserKilled` comes before every `UserConnected`;
/// - a `UserConnected` never takes a nick another session holds; a `NickChange` does so only as the swap fallback,
///   when no collision-free order is left: every rename still to come (this one included) is blocked at that point,
///   since a free rename only releases a nick and so taking any free one first never hurts (`collision_free_left`);
/// - per channel: Created < Part/Kick < Join < MemberStatus < ModeChange < BanRemoved < BanAdded < Topic <
///   Destroyed.
fn minimal_and_ordered(old: &State, new: &State) -> Result<(), TestCaseError> {
    let events = derive(old, new, &[]);
    let target = ServiceView::from_state(new);
    let mut view = ServiceView::from_state(old);
    let mut hydra: BTreeMap<SessionId, usize> = BTreeMap::new();
    let mut ranks: BTreeMap<String, u8> = BTreeMap::new();
    let mut connected = false;
    let mut after_connect: Option<SessionId> = None;
    for (i, e) in events.iter().enumerate() {
        match e {
            NetEvent::UserQuit { .. } | NetEvent::UserKilled { .. } => {
                prop_assert!(!connected, "removal {} after a connect: {:#?}", i, events);
            }
            NetEvent::UserConnected { session, nick, .. } => {
                connected = true;
                prop_assert!(
                    !held_by_other(&view, *session, nick),
                    "connect {} takes a held nick: {:#?}",
                    i,
                    events
                );
            }
            NetEvent::NickChange { session, new, .. } if held_by_other(&view, *session, new) => {
                let pending: Vec<(SessionId, &str)> = events[i..]
                    .iter()
                    .filter_map(|e| match e {
                        NetEvent::NickChange { session, new, .. } => Some((*session, new.as_str())),
                        _ => None,
                    })
                    .collect();
                prop_assert!(
                    !collision_free_left(&view, &pending),
                    "rename {} collides while a collision-free order exists: {:#?}",
                    i,
                    events
                );
                prop_assert!(
                    pending.iter().all(|(s, n)| held_by_other(&view, *s, n)),
                    "rename {} collides while another rename is free: {:#?}",
                    i,
                    events
                );
            }
            _ => {}
        }
        if let Some((key, rank)) = channel_rank(e) {
            let last = ranks.insert(key, rank).unwrap_or(0);
            prop_assert!(last <= rank, "channel order broken at {}: {:#?}", i, events);
        }
        let before = view.clone();
        view.apply(e);
        if let NetEvent::HydraChange { session } = e {
            let n = hydra.entry(*session).or_default();
            *n += 1;
            prop_assert_eq!(*n, 1, "HydraChange twice for {:?}: {:#?}", session, events);
            prop_assert_eq!(
                view.users.get(session).map(|u| u.hydra),
                target.users.get(session).map(|u| u.hydra),
                "HydraChange {} leaves the wrong presence: {:#?}",
                i,
                events
            );
        } else if !is_link(e) {
            // Link events are not part of the view; `links_as_defined` checks them.
            prop_assert_ne!(&before, &view, "event {} changes nothing: {:#?}", i, events);
        }
        // Field events right after a `UserConnected` move a field off the default it inserted.
        match (e, field_session(e)) {
            (NetEvent::UserConnected { session, .. }, _) => after_connect = Some(*session),
            (NetEvent::HydraChange { session }, _) if after_connect == Some(*session) => {}
            (_, Some(s)) if after_connect == Some(s) => {
                let u = &view.users[&s];
                let default = ViewUser {
                    nick: u.nick.clone(),
                    ..ViewUser::default()
                };
                prop_assert_ne!(u, &default, "field event {} after connect is a no-op", i);
            }
            _ => after_connect = None,
        }
    }
    prop_assert_eq!(view, target, "events: {:#?}", events);
    links_as_defined(old, new, &events)
}

fn is_link(e: &NetEvent) -> bool {
    matches!(
        e,
        NetEvent::ServerSplit { .. } | NetEvent::ServerLinked { .. }
    )
}

/// The link events of `events` (derived from `old` to `new`) are exactly the members of `new`'s config whose link
/// state flipped, one each, in `ServerId` order, with the time it left for a split, and they come first, after only a
/// `NetConfigChanged`. A member is linked unless the state's side leaves it out, and one not configured in `old`
/// counts as linked there.
fn links_as_defined(old: &State, new: &State, events: &[NetEvent]) -> Result<(), TestCaseError> {
    let linked = |s: &State, id: ServerId| s.side.as_ref().is_none_or(|side| side.contains(&id));
    let mut expected = Vec::new();
    if let Some(net) = &new.network {
        let mut members: Vec<&NetMember> = net.members.iter().collect();
        members.sort_by_key(|m| m.id);
        for m in members {
            let configured = old
                .network
                .as_ref()
                .is_some_and(|n| n.members.iter().any(|o| o.id == m.id));
            match (!configured || linked(old, m.id), linked(new, m.id)) {
                (true, false) => expected.push(NetEvent::ServerSplit {
                    name: m.name.clone(),
                    since_ms: new.absent_since.get(&m.id).map(|s| s.wall_ms),
                }),
                (false, true) => expected.push(NetEvent::ServerLinked {
                    name: m.name.clone(),
                }),
                _ => {}
            }
        }
    }
    let skip = usize::from(matches!(
        events.first(),
        Some(NetEvent::NetConfigChanged { .. })
    ));
    let leading: Vec<NetEvent> = events
        .iter()
        .skip(skip)
        .take_while(|e| is_link(e))
        .cloned()
        .collect();
    prop_assert_eq!(&leading, &expected, "link events: {:#?}", events);
    prop_assert_eq!(
        events.iter().filter(|e| is_link(e)).count(),
        expected.len(),
        "link events out of place: {:#?}",
        events
    );
    Ok(())
}

/// Whether the renames `pending` can all run, from `view`, without ever taking a nick held by another session: a
/// rename whose nick is free only releases one, so taking free ones greedily finds an order whenever one exists.
fn collision_free_left(view: &ServiceView, pending: &[(SessionId, &str)]) -> bool {
    let mut view = view.clone();
    let mut pending = pending.to_vec();
    while let Some(idx) = pending
        .iter()
        .position(|(s, n)| !held_by_other(&view, *s, n))
    {
        let (s, n) = pending.remove(idx);
        if let Some(u) = view.users.get_mut(&s) {
            u.nick = n.to_string();
        }
    }
    pending.is_empty()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    /// Applying `derive(old, new)` to `old` reproduces `new`, for random state pairs.
    #[test]
    fn derive_is_the_inverse_of_apply((old, new) in spec_pair()) {
        inverse(&build(&old), &build(&new))?;
    }

    /// Deriving a state against itself yields no events.
    #[test]
    fn derive_of_equal_states_is_empty((old, _new) in spec_pair()) {
        let old = build(&old);
        prop_assert!(derive(&old, &old, &[]).is_empty());
    }

    /// Random swaps and rotations of nicks between users still invert and stay minimal and ordered.
    #[test]
    fn nick_permutations_invert((old, new) in swap_pair()) {
        let (old, new) = (build(&old), build(&new));
        inverse(&old, &new)?;
        minimal_and_ordered(&old, &new)?;
        if reversible(&old, &new) {
            minimal_and_ordered(&new, &old)?;
        }
    }

    /// The derived events contain nothing redundant and follow the documented order, in both directions when reversible.
    #[test]
    fn derive_is_minimal_and_ordered((old, new) in spec_pair()) {
        let (old, new) = (build(&old), build(&new));
        minimal_and_ordered(&old, &new)?;
        if reversible(&old, &new) {
            minimal_and_ordered(&new, &old)?;
        }
    }

    /// With arbitrary hints, the events differ from the unhinted ones only in decoration and still fold to the new state.
    #[test]
    fn hints_only_decorate(
        (old, new) in spec_pair(),
        specs in proptest::collection::vec(hint_spec(), 0..24),
    ) {
        let (old, new) = (build(&old), build(&new));
        let hints = hints_for(&old, &new, &specs);
        let plain = derive(&old, &new, &[]);
        let decorated = derive(&old, &new, &hints);
        prop_assert_eq!(
            normalise(&decorated),
            normalise(&plain),
            "hints: {:#?}",
            hints
        );
        let mut view = ServiceView::from_state(&old);
        view.apply_all(&decorated);
        prop_assert_eq!(view, ServiceView::from_state(&new), "events: {:#?}", decorated);
    }
}

/// The generated pairs are not vacuous for records and links: they change G-lines and jupes in place and move members
/// off and back onto the side, so the properties above also cover `GlineChanged`, `JupeChanged`, `ServerSplit` and
/// `ServerLinked`.
#[test]
fn generated_pairs_change_records_and_links() {
    let seen = std::cell::RefCell::new(BTreeMap::<&str, u32>::new());
    proptest::test_runner::TestRunner::new(ProptestConfig::with_cases(512))
        .run(&spec_pair(), |(old, new)| {
            for e in derive(&build(&old), &build(&new), &[]) {
                let kind = match e {
                    NetEvent::GlineChanged { .. } => "GlineChanged",
                    NetEvent::JupeChanged { .. } => "JupeChanged",
                    NetEvent::ServerSplit { .. } => "ServerSplit",
                    NetEvent::ServerLinked { .. } => "ServerLinked",
                    _ => continue,
                };
                *seen.borrow_mut().entry(kind).or_default() += 1;
            }
            Ok(())
        })
        .unwrap();
    let seen = seen.into_inner();
    for kind in ["GlineChanged", "JupeChanged", "ServerSplit", "ServerLinked"] {
        assert!(
            seen.get(kind).is_some_and(|n| *n > 0),
            "no {kind}: {seen:?}"
        );
    }
}
