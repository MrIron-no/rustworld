//! The kind of each derived `Join` (crate docs of `derive`, "Join kinds"): GNUWorld's `JoinKind` (`include/events.h`)
//! told from the ircu3 events that made the membership.

#![allow(clippy::unwrap_used)]

mod common;

use ircu3_core::event::{Payload, ServiceAct};
use ircu3_core::p10::{BurstMember, P10Op};
use ircu3_core::state::ChannelModes;
use rustworld_core::derive::derive;
use rustworld_core::{JoinKind, NetEvent};
use rustworld_mesh::testkit::{StateBuilder, sid};
use rustworld_mesh::{SessionId, State};

use common::*;

fn users() -> StateBuilder {
    StateBuilder::new()
        .user(1, "a", "i", "h", "10.0.0.1")
        .user(2, "b", "i", "h", "10.0.0.2")
        .user(3, "c", "i", "h", "10.0.0.3")
}

/// The `(channel, session, kind)` of each `Join` from `old` to `new` with `hints`.
fn joins(
    old: &State,
    new: &State,
    hints: &[ircu3_core::event::Event],
) -> Vec<(String, SessionId, JoinKind)> {
    derive(old, new, hints)
        .into_iter()
        .filter_map(|e| match e {
            NetEvent::Join {
                channel,
                session,
                kind,
            } => Some((channel, session, kind)),
            _ => None,
        })
        .collect()
}

fn channel_join(seq: u64, session: u128, channel: &str) -> ircu3_core::event::Event {
    hint(
        seq,
        Payload::ChannelJoin {
            session: sid(session),
            channel: channel.into(),
            key: None,
        },
    )
}

/// A mesh `ChannelJoin` to an existing channel is live; the first to a new channel creates it (GNUWorld's `msg_J`
/// turns a `JOIN` to an unknown channel into a create), and a later one in the same update is live.
#[test]
fn mesh_joins_are_live_or_create() {
    let old = users().member("#old", 3, false, false).build();
    let new = users()
        .member("#old", 3, false, false)
        .member("#old", 1, false, false)
        .member("#new", 1, true, false)
        .member("#new", 2, false, false)
        .build();
    let hints = [
        channel_join(1, 1, "#old"),
        channel_join(2, 1, "#New"),
        channel_join(3, 2, "#new"),
    ];
    assert_eq!(
        joins(&old, &new, &hints),
        [
            ("#new".to_owned(), sid(1), JoinKind::Create),
            ("#new".to_owned(), sid(2), JoinKind::Live),
            ("#old".to_owned(), sid(1), JoinKind::Live),
        ]
    );
}

/// P10 `JOIN`, `CREATE` and `BURST` lines give GNUWorld's three kinds (`msg_J`, `msg_C`, `msg_B`).
#[test]
fn p10_lines_give_join_create_and_burst() {
    let old = users().member("#j", 3, false, false).build();
    let new = users()
        .member("#j", 3, false, false)
        .member("#j", 1, false, false)
        .member("#c", 2, true, false)
        .member("#b", 1, false, false)
        .member("#b", 3, true, false)
        .build();
    let hints = [hint(
        1,
        Payload::P10Ops {
            ops: vec![
                P10Op::Join {
                    session: sid(1),
                    channel: "#j".into(),
                    ts: None,
                },
                P10Op::Create {
                    session: sid(2),
                    channel: "#c".into(),
                    ts: 1,
                },
                P10Op::Burst {
                    channel: "#b".into(),
                    ts: 1,
                    modes: ChannelModes::default(),
                    members: vec![
                        BurstMember {
                            session: sid(1),
                            op: false,
                            voice: false,
                        },
                        BurstMember {
                            session: sid(3),
                            op: true,
                            voice: false,
                        },
                    ],
                    bans: Vec::new(),
                },
            ],
        },
    )];
    assert_eq!(
        joins(&old, &new, &hints),
        [
            ("#b".to_owned(), sid(1), JoinKind::Burst),
            ("#b".to_owned(), sid(3), JoinKind::Burst),
            ("#c".to_owned(), sid(2), JoinKind::Create),
            ("#j".to_owned(), sid(1), JoinKind::Live),
        ]
    );
}

/// A service's burst join is a burst; a membership no hint accounts for (a merge) is a burst too.
#[test]
fn burst_joins_and_merges_are_bursts() {
    let old = users().build();
    let new = users()
        .member("#svc", 1, true, false)
        .member("#merged", 2, false, false)
        .build();
    let hints = [hint(
        1,
        Payload::ServiceAct {
            act: ServiceAct::BurstJoin {
                channel: "#svc".into(),
                ts: None,
                modes: ChannelModes::default(),
                op: true,
                voice: false,
            },
            by: Some(sid(1)),
        },
    )];
    assert_eq!(
        joins(&old, &new, &hints),
        [
            ("#merged".to_owned(), sid(2), JoinKind::Burst),
            ("#svc".to_owned(), sid(1), JoinKind::Burst),
        ]
    );
}

/// The last arrival counts: a burst member who parts and joins again live is live.
#[test]
fn the_last_arrival_counts() {
    let old = users().member("#c", 3, false, false).build();
    let new = users()
        .member("#c", 3, false, false)
        .member("#c", 1, false, false)
        .build();
    let burst = hint(
        1,
        Payload::P10Ops {
            ops: vec![P10Op::Burst {
                channel: "#c".into(),
                ts: 1,
                modes: ChannelModes::default(),
                members: vec![BurstMember {
                    session: sid(1),
                    op: false,
                    voice: false,
                }],
                bans: Vec::new(),
            }],
        },
    );
    let part = hint(
        2,
        Payload::ChannelPart {
            session: sid(1),
            channel: "#c".into(),
            reason: String::new(),
        },
    );
    let hints = [burst, part, channel_join(3, 1, "#c")];
    assert_eq!(
        joins(&old, &new, &hints),
        [("#c".to_owned(), sid(1), JoinKind::Live)]
    );
}
