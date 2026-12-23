//! Tests of `derive_live`: an ordinary update (`full = false`) derives exactly what `derive` does; a full update
//! (rewind, released stall, loaded log) keeps only the events inside the hints' footprint, in `derive`'s order.

#![allow(clippy::unwrap_used)]

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};

use ircu3_core::event::{ChanFlag, Event, ModeChange, Payload, ServiceAct};
use ircu3_core::hlc::Stamp;
use ircu3_core::ids::ServerId;
use ircu3_core::netconfig::{NetConfig, NetMember, NetRole};
use proptest::prelude::*;
use proptest::test_runner::TestRunner;
use rustworld_core::NetEvent;
use rustworld_core::derive::{derive, derive_live};
use rustworld_mesh::State;
use rustworld_mesh::testkit::{StateBuilder, sid};

mod common;

use common::*;

fn user(b: StateBuilder, n: u128, nick: &str) -> StateBuilder {
    b.user(n, nick, "i", "h", "10.0.0.1")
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

/// A network of hub 1, leaf 2 and service 3.
fn mesh_config(version: u64) -> NetConfig {
    let mut c = netconfig(version);
    c.members = vec![
        member(1, "hub.example", NetRole::Hub),
        member(2, "leaf.example", NetRole::Leaf),
        member(3, "services.example", NetRole::Service),
    ];
    c
}

fn partition(side: &[u32]) -> Payload {
    Payload::Partition {
        side: side.iter().map(|id| ServerId(*id)).collect(),
        cut: BTreeMap::new(),
    }
}

/// Whether `sub` is `full` with some events left out, the rest in their order.
fn is_subsequence(sub: &[NetEvent], full: &[NetEvent]) -> bool {
    let mut rest = full.iter();
    sub.iter().all(|e| rest.any(|f| f == e))
}

/// A rewind that places a ban before a join the member made: the live state loses the member and gains the ban, but
/// only the ban was inserted, so only `BanAdded` is emitted (no `Part` for a join that, in the corrected history,
/// never happened).
#[test]
fn ban_then_join_rewind_gives_the_ban_only() {
    let old = user(user(StateBuilder::new(), 1, "op"), 2, "u")
        .member("#c", 1, true, false)
        .member("#c", 2, false, false)
        .build();
    let new = user(user(StateBuilder::new(), 1, "op"), 2, "u")
        .member("#c", 1, true, false)
        .ban("#c", "*!*@h", "op")
        .build();
    let hints = [hint(
        1,
        Payload::ChannelMode {
            session: sid(1),
            channel: "#C".into(),
            changes: vec![ModeChange::Ban {
                mask: "*!*@h".into(),
                on: true,
            }],
        },
    )];
    assert!(
        derive(&old, &new, &hints)
            .iter()
            .any(|e| matches!(e, NetEvent::Part { .. }))
    );
    assert_eq!(
        derive_live(&old, &new, &hints, true),
        vec![NetEvent::BanAdded {
            channel: "#c".into(),
            mask: "*!*@h".into(),
        }]
    );
    // The same pair as an ordinary update derives everything.
    assert_eq!(
        derive_live(&old, &new, &hints, false),
        derive(&old, &new, &hints)
    );
}

/// A rewind that inserted nothing new (a reorder only) emits nothing, however much the state moved.
#[test]
fn rewind_with_empty_hints_emits_nothing() {
    let old = user(user(StateBuilder::new(), 1, "a"), 2, "b")
        .member("#c", 1, true, false)
        .member("#c", 2, false, false)
        .topic("#c", "t", "a")
        .gline("*@x.example", "r")
        .build();
    let new = user(user(StateBuilder::new(), 1, "a2"), 3, "c")
        .member("#d", 3, true, false)
        .build();
    assert!(!derive(&old, &new, &[]).is_empty());
    assert!(derive_live(&old, &new, &[], true).is_empty());
}

/// A change of side (a partition, even one ircu3 reached by a rewind) is network-wide: everything is emitted,
/// including the split and the quits of the users left behind.
#[test]
fn side_change_emits_split_and_quits() {
    let old = user(user(StateBuilder::new(), 1, "a"), 2, "b")
        .netconfig(mesh_config(1))
        .member("#c", 2, false, false)
        .build();
    let mut new = user(StateBuilder::new(), 1, "a")
        .netconfig(mesh_config(1))
        .build();
    new.side = Some(BTreeSet::from([ServerId(1), ServerId(3)]));
    new.absent_since.insert(
        ServerId(2),
        Stamp {
            wall_ms: 5_000,
            ..Stamp::ZERO
        },
    );
    let events = derive_live(&old, &new, &[], true);
    assert_eq!(events, derive(&old, &new, &[]));
    assert!(events.contains(&NetEvent::ServerSplit {
        name: "leaf.example".into(),
        since_ms: Some(5_000),
    }));
    assert!(events.iter().any(|e| matches!(
        e,
        NetEvent::UserQuit { session, .. } if *session == sid(2)
    )));
}

/// A G-line hint covers the users it may have removed: their quits (and kills) are admitted, other users' changes are
/// not.
#[test]
fn gline_hint_admits_quits() {
    let old = user(user(user(StateBuilder::new(), 1, "a"), 2, "b"), 3, "c")
        .user(4, "d", "i", "elsewhere", "10.0.0.2")
        .build();
    let new = user(user(StateBuilder::new(), 2, "b2"), 3, "c")
        .gline("*@h", "r")
        .build();
    let gline = Payload::GlineSet {
        session: sid(3),
        mask: "*@h".into(),
        reason: "r".into(),
        expire_ms: u64::MAX,
        lifetime_ms: u64::MAX,
        active: Some(true),
    };
    let events = derive_live(&old, &new, &[hint(1, gline)], true);
    assert!(events.iter().any(|e| matches!(
        e,
        NetEvent::UserQuit { session, .. } if *session == sid(1)
    )));
    assert!(
        events
            .iter()
            .any(|e| matches!(e, NetEvent::GlineAdded { .. }))
    );
    assert!(
        events.iter().any(|e| matches!(
            e,
            NetEvent::UserQuit { session, .. } if *session == sid(4)
        )),
        "the quit of a user the mask does not match is admitted too"
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, NetEvent::NickChange { .. }))
    );

    // A service's G-line does the same.
    let act = Payload::ServiceAct {
        by: None,
        act: ServiceAct::Gline {
            mask: "*@h".into(),
            reason: "r".into(),
            expire_ms: u64::MAX,
            lifetime_ms: u64::MAX,
            active: Some(true),
        },
    };
    let events = derive_live(&old, &new, &[hint(1, act)], true);
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, NetEvent::UserQuit { .. } | NetEvent::UserKilled { .. }))
            .count(),
        2
    );
}

/// Old state for the departure tests: user 1 alone in `#C` (and in `#shared` with user 2), user 3 alone in `#d`.
fn departure_old() -> State {
    user(user(user(StateBuilder::new(), 1, "a"), 2, "b"), 3, "c")
        .member("#C", 1, false, false)
        .member("#shared", 1, false, false)
        .member("#shared", 2, false, false)
        .member("#d", 3, false, false)
        .build()
}

/// New state for the departure tests: users 1 and 3 are gone, so `#C` and `#d` are empty and destroyed.
fn departure_new() -> State {
    user(StateBuilder::new(), 2, "b")
        .member("#shared", 2, false, false)
        .build()
}

/// The removal of user 1 and the destruction of `#C`, and nothing about user 3 or `#d` (a silent correction).
fn assert_user_1_departs(hints: &[Event]) {
    let (old, new) = (departure_old(), departure_new());
    let events = derive_live(&old, &new, hints, true);
    assert!(
        events.iter().any(|e| matches!(
            e,
            NetEvent::UserQuit { session, .. } | NetEvent::UserKilled { session, .. }
                if *session == sid(1)
        )),
        "{events:#?}"
    );
    assert!(
        events.contains(&NetEvent::ChannelDestroyed {
            channel: "#C".into(),
        }),
        "{events:#?}"
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, NetEvent::Part { .. } | NetEvent::Kick { .. })),
        "{events:#?}"
    );
}

/// A quit hint that empties a channel covers the channel's destruction.
#[test]
fn quit_hint_admits_destruction_of_emptied_channel() {
    assert_user_1_departs(&[hint(
        1,
        Payload::UserQuit {
            session: sid(1),
            reason: "bye".into(),
        },
    )]);
    let (old, new) = (departure_old(), departure_new());
    let events = derive_live(
        &old,
        &new,
        &[hint(
            1,
            Payload::UserQuit {
                session: sid(1),
                reason: "bye".into(),
            },
        )],
        true,
    );
    assert_eq!(
        events,
        vec![
            NetEvent::UserQuit {
                session: sid(1),
                nick: "a".into(),
                reason: "bye".into(),
                hinted: true,
            },
            NetEvent::ChannelDestroyed {
                channel: "#C".into(),
            },
        ]
    );
}

/// A kill hint that empties a channel covers the channel's destruction.
#[test]
fn kill_hint_admits_destruction_of_emptied_channel() {
    assert_user_1_departs(&[hint(
        1,
        Payload::UserKill {
            session: sid(2),
            target: sid(1),
            reason: "out".into(),
        },
    )]);
}

/// A service's kill that empties a channel covers the channel's destruction.
#[test]
fn service_kill_hint_admits_destruction_of_emptied_channel() {
    assert_user_1_departs(&[hint(
        1,
        Payload::ServiceAct {
            by: None,
            act: ServiceAct::Kill {
                target: sid(1),
                reason: "out".into(),
            },
        },
    )]);
}

/// A G-line explains every departure, so every channel the departed users emptied is destroyed.
#[test]
fn gline_hint_admits_destruction_of_emptied_channels() {
    let (old, new) = (departure_old(), departure_new());
    let gline = Payload::GlineSet {
        session: sid(2),
        mask: "*@h".into(),
        reason: "r".into(),
        expire_ms: u64::MAX,
        lifetime_ms: u64::MAX,
        active: Some(true),
    };
    let events = derive_live(&old, &new, &[hint(1, gline)], true);
    for ch in ["#C", "#d"] {
        assert!(
            events.contains(&NetEvent::ChannelDestroyed { channel: ch.into() }),
            "{events:#?}"
        );
    }
}

/// A departure no hint explains is a silent correction: neither the removal nor the channel's destruction is
/// emitted.
#[test]
fn unexplained_departure_emits_no_destruction() {
    let (old, new) = (departure_old(), departure_new());
    let events = derive_live(
        &old,
        &new,
        &[hint(
            1,
            Payload::NickChange {
                session: sid(2),
                nick: "b".into(),
            },
        )],
        true,
    );
    assert!(events.is_empty(), "{events:#?}");
}

/// A join that created a channel covers the channel's creation and the creator's op, but not other channels.
#[test]
fn join_hint_admits_creation_and_creator_status() {
    let old = user(user(StateBuilder::new(), 1, "a"), 2, "b")
        .member("#other", 2, false, false)
        .build();
    let new = user(user(StateBuilder::new(), 1, "a"), 2, "b")
        .member("#other", 2, false, false)
        .topic("#other", "t", "b")
        .member("#new", 1, true, false)
        .build();
    let join = Payload::ChannelJoin {
        session: sid(1),
        channel: "#NEW".into(),
        key: None,
    };
    assert_eq!(
        derive_live(&old, &new, &[hint(1, join)], true),
        vec![
            NetEvent::ChannelCreated {
                channel: "#new".into(),
            },
            NetEvent::Join {
                channel: "#new".into(),
                session: sid(1),
                kind: rustworld_core::JoinKind::Create,
            },
            NetEvent::MemberStatus {
                channel: "#new".into(),
                session: sid(1),
                op: true,
                voice: false,
                by: None,
                was_op: false,
                was_voice: false,
            },
        ]
    );
}

/// A mode hint covers the channel's modes, bans, topic and member status, by casefolded name.
#[test]
fn channel_hint_admits_the_channel_by_casefolded_name() {
    let old = user(StateBuilder::new(), 1, "a")
        .member("#c[", 1, false, false)
        .build();
    let new = user(StateBuilder::new(), 1, "a")
        .member("#c[", 1, true, false)
        .topic("#c[", "t", "a")
        .build();
    let mode = Payload::ServiceAct {
        by: None,
        act: ServiceAct::Mode {
            channel: "#C{".into(),
            changes: vec![ModeChange::Flag {
                flag: ChanFlag::Moderated,
                on: true,
            }],
        },
    };
    let events = derive_live(&old, &new, &[hint(1, mode)], true);
    assert_eq!(events, derive(&old, &new, &[]));
    assert_eq!(events.len(), 2);
}

/// A network config change is admitted on its own (config version changed), without other events.
#[test]
fn config_version_change_admits_config_events_only() {
    let old = user(StateBuilder::new(), 1, "a")
        .netconfig(mesh_config(1))
        .build();
    let new = user(StateBuilder::new(), 1, "a2")
        .netconfig(mesh_config(2))
        .build();
    assert_eq!(
        derive_live(&old, &new, &[], true),
        vec![NetEvent::NetConfigChanged { version: 2 }]
    );
}

/// Extra hints beyond the decorating kinds of `hints_for`: payloads that widen the footprint (user, channel, G-line)
/// or change nothing in it.
fn extra_hint(kind: u8, session: u128, chan: usize) -> Payload {
    let session = sid(session);
    let channel = CHANNELS[chan].to_string();
    match kind {
        0 => Payload::NickChange {
            session,
            nick: "n".into(),
        },
        1 => Payload::UserAway {
            session,
            message: None,
        },
        2 => Payload::ChannelMode {
            session,
            channel,
            changes: Vec::new(),
        },
        3 => Payload::ClearMode {
            session,
            channel,
            modes: "b".into(),
        },
        4 => Payload::GlineSet {
            session,
            mask: GLINES[chan % GLINES.len()].into(),
            reason: "r".into(),
            expire_ms: 0,
            lifetime_ms: 0,
            active: None,
        },
        5 => Payload::ChannelReveal { session, channel },
        6 => Payload::ServiceAct {
            by: None,
            act: ServiceAct::Kick {
                channel,
                target: session,
                reason: String::new(),
            },
        },
        _ => Payload::Probe { value: 0 },
    }
}

fn mixed_hints(
    old: &State,
    new: &State,
    specs: &[HintSpec],
    extra: &[(u8, u128, usize)],
) -> Vec<Event> {
    let mut hints = hints_for(old, new, specs);
    for (kind, session, chan) in extra {
        let seq = hints.len() as u64;
        hints.push(hint(seq, extra_hint(*kind, *session, *chan)));
    }
    hints
}

fn extra_spec() -> impl Strategy<Value = Vec<(u8, u128, usize)>> {
    proptest::collection::vec((0u8..8, 1u128..=11, 0..CHANNELS.len()), 0..6)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// An ordinary update derives exactly what `derive` does.
    #[test]
    fn ordinary_update_is_derive(
        (old, new) in spec_pair(),
        specs in proptest::collection::vec(hint_spec(), 0..12),
        extra in extra_spec(),
    ) {
        let (old, new) = (build(&old), build(&new));
        let hints = mixed_hints(&old, &new, &specs, &extra);
        prop_assert_eq!(derive_live(&old, &new, &hints, false), derive(&old, &new, &hints));
    }

    /// A full update whose hints include a network-wide payload emits everything `derive` does.
    #[test]
    fn full_update_with_a_network_wide_hint_is_derive(
        (old, new) in spec_pair(),
        specs in proptest::collection::vec(hint_spec(), 0..12),
        at in any::<prop::sample::Index>(),
        config in any::<bool>(),
    ) {
        let (old, new) = (build(&old), build(&new));
        let mut hints = hints_for(&old, &new, &specs);
        let wide = if config {
            Payload::NetworkConfig { config: netconfig(9), signature: Vec::new(), votes: 0 }
        } else {
            partition(&[1, 2, 3])
        };
        hints.insert(at.index(hints.len() + 1), hint(0, wide));
        prop_assert_eq!(derive_live(&old, &new, &hints, true), derive(&old, &new, &hints));
    }

    /// A full update with no hints, the same side and the same config version emits nothing.
    #[test]
    fn full_update_without_hints_is_silent((old, mut new) in spec_pair()) {
        new.netconfig = old.netconfig;
        new.links = old.links;
        let (old, new) = (build(&old), build(&new));
        prop_assert!(derive_live(&old, &new, &[], true).is_empty());
    }
}

/// A full update emits some of `derive`'s events, in their order. The run also checks that it is not vacuous: some
/// cases drop events and some keep events.
#[test]
fn full_update_is_a_subsequence_of_derive() {
    let dropped = Cell::new(0u32);
    let kept = Cell::new(0u32);
    let strategy = (
        spec_pair(),
        proptest::collection::vec(hint_spec(), 0..12),
        extra_spec(),
    );
    TestRunner::new(ProptestConfig::with_cases(256))
        .run(&strategy, |((old, new), specs, extra)| {
            let (old, new) = (build(&old), build(&new));
            let hints = mixed_hints(&old, &new, &specs, &extra);
            let all = derive(&old, &new, &hints);
            let live = derive_live(&old, &new, &hints, true);
            prop_assert!(
                is_subsequence(&live, &all),
                "live: {:#?}\nall: {:#?}",
                live,
                all
            );
            if live.len() < all.len() {
                dropped.set(dropped.get() + 1);
            }
            if !live.is_empty() {
                kept.set(kept.get() + 1);
            }
            Ok(())
        })
        .unwrap();
    assert!(dropped.get() > 0, "no case dropped an event");
    assert!(kept.get() > 0, "no case kept an event");
}
