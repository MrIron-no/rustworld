//! The actor and the previous status of each derived `MemberStatus` (crate docs of `derive`, "Member status
//! actors"): GNUWorld's `theChanUser` of `OnChannelModeO`, NULL for a server, a burst, a `CLEARMODE` or a TS takeover.

#![allow(clippy::unwrap_used)]

mod common;

use ircu3_core::event::{Event, ModeChange, Payload, ServiceAct};
use ircu3_core::hlc::Stamp;
use ircu3_core::ids::{Incarnation, OriginId, ServerId};
use ircu3_core::netconfig::{NetConfig, NetMember, NetRole};
use ircu3_core::p10::{BurstMember, P10Op, P10Source, ServerNumeric};
use ircu3_core::service::{Scope, Scopes, ServiceGrant};
use ircu3_core::state::ChannelModes;
use rustworld_core::NetEvent;
use rustworld_core::derive::derive;
use rustworld_mesh::testkit::{StateBuilder, sid};
use rustworld_mesh::{SessionId, State};

use common::*;

fn users() -> StateBuilder {
    StateBuilder::new()
        .user(1, "a", "i", "h", "10.0.0.1")
        .user(2, "b", "i", "h", "10.0.0.2")
        .user(3, "svc", "i", "h", "10.0.0.3")
}

/// `(session, op, voice, by, was_op, was_voice)` of each `MemberStatus` from `old` to `new` with `hints`.
type Status = (SessionId, bool, bool, Option<SessionId>, bool, bool);

fn statuses(old: &State, new: &State, hints: &[Event]) -> Vec<Status> {
    derive(old, new, hints)
        .into_iter()
        .filter_map(|e| match e {
            NetEvent::MemberStatus {
                session,
                op,
                voice,
                by,
                was_op,
                was_voice,
                ..
            } => Some((session, op, voice, by, was_op, was_voice)),
            _ => None,
        })
        .collect()
}

fn op(target: u128, on: bool) -> ModeChange {
    ModeChange::Op {
        target: sid(target),
        on,
    }
}

fn mode(seq: u64, actor: u128, channel: &str, changes: Vec<ModeChange>) -> Event {
    hint(
        seq,
        Payload::ChannelMode {
            session: sid(actor),
            channel: channel.into(),
            changes,
        },
    )
}

fn service_act(seq: u64, by: Option<u128>, act: ServiceAct) -> Event {
    hint(
        seq,
        Payload::ServiceAct {
            act,
            by: by.map(sid),
        },
    )
}

/// Server 9 as a service member whose grant holds `scopes`; user 3 is its pseudo-user in both states.
fn with_service(old: &mut State, new: &mut State, scopes: &[Scope]) {
    let mut c: NetConfig = netconfig(1);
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
    for s in [old, new] {
        s.network = Some(c.clone());
        s.users.get_mut(&sid(3)).unwrap().owner = OriginId {
            server: ServerId(9),
            incarnation: Incarnation(1),
        };
    }
}

/// 1 (an op) and 2 in `#c`, 2 opped in `new`.
fn opped_pair() -> (State, State) {
    let old = users()
        .member("#c", 1, true, false)
        .member("#c", 2, false, false)
        .build();
    let new = users()
        .member("#c", 1, true, false)
        .member("#c", 2, true, false)
        .build();
    (old, new)
}

/// A member's `MODE +o` names it as the actor; the target was not opped before.
#[test]
fn a_members_mode_names_the_actor() {
    let (old, new) = opped_pair();
    assert_eq!(
        statuses(&old, &new, &[mode(1, 1, "#C", vec![op(2, true)])]),
        [(sid(2), true, false, Some(sid(1)), false, false)]
    );
    // A P10 `MODE` and `OPMODE` from a member user, too.
    for p10 in [
        P10Op::Mode {
            by: P10Source::User(sid(1)),
            channel: "#c".into(),
            changes: vec![op(2, true)],
            ts: None,
        },
        P10Op::OpMode {
            by: P10Source::User(sid(1)),
            channel: "#c".into(),
            changes: vec![op(2, true)],
        },
    ] {
        let hints = [hint(1, Payload::P10Ops { ops: vec![p10] })];
        assert_eq!(
            statuses(&old, &new, &hints),
            [(sid(2), true, false, Some(sid(1)), false, false)]
        );
    }
}

/// A server's mode, a burst, a `CLEARMODE` and no hint at all give no actor.
#[test]
fn server_burst_and_clearmode_give_no_actor() {
    let (old, new) = opped_pair();
    let server = [
        service_act(
            1,
            None,
            ServiceAct::Mode {
                channel: "#c".into(),
                changes: vec![op(2, true)],
            },
        ),
        hint(
            1,
            Payload::P10Ops {
                ops: vec![P10Op::Mode {
                    by: P10Source::Server(ServerNumeric(5)),
                    channel: "#c".into(),
                    changes: vec![op(2, true)],
                    ts: None,
                }],
            },
        ),
    ];
    for h in server {
        assert_eq!(
            statuses(&old, &new, &[h]),
            [(sid(2), true, false, None, false, false)]
        );
    }
    assert_eq!(
        statuses(&old, &new, &[]),
        [(sid(2), true, false, None, false, false)]
    );
    // A later server mode overrides a member's earlier one.
    let hints = [
        mode(1, 1, "#c", vec![op(2, true)]),
        service_act(
            2,
            None,
            ServiceAct::Mode {
                channel: "#c".into(),
                changes: vec![op(2, true)],
            },
        ),
    ];
    assert_eq!(
        statuses(&old, &new, &hints),
        [(sid(2), true, false, None, false, false)]
    );

    // A burst member.
    let old = users().member("#c", 1, true, false).build();
    let new = users()
        .member("#c", 1, true, false)
        .member("#c", 2, true, false)
        .build();
    let burst = hint(
        1,
        Payload::P10Ops {
            ops: vec![P10Op::Burst {
                channel: "#c".into(),
                ts: 1,
                modes: ChannelModes::default(),
                members: vec![BurstMember {
                    session: sid(2),
                    op: true,
                    voice: false,
                }],
                bans: Vec::new(),
            }],
        },
    );
    assert_eq!(
        statuses(&old, &new, &[burst]),
        [(sid(2), true, false, None, false, false)]
    );

    // A CLEARMODE after a member's deop wipes the actor.
    let old = users()
        .member("#c", 1, true, false)
        .member("#c", 2, true, false)
        .build();
    let new = users()
        .member("#c", 1, false, false)
        .member("#c", 2, false, false)
        .build();
    let hints = [
        mode(1, 1, "#c", vec![op(2, false)]),
        hint(
            2,
            Payload::ClearMode {
                session: sid(1),
                channel: "#c".into(),
                modes: "o".into(),
            },
        ),
    ];
    assert_eq!(
        statuses(&old, &new, &hints),
        [
            (sid(1), false, false, None, true, false),
            (sid(2), false, false, None, true, false),
        ]
    );
}

/// A burst with an older TS takes the channel over: the ops it wipes have no actor, even after a member's mode.
#[test]
fn ts_takeover_gives_no_actor() {
    let mut old = users()
        .member("#c", 1, true, false)
        .member("#c", 2, false, false)
        .build();
    old.channels.get_mut("#c").unwrap().created = Stamp {
        wall_ms: 100_000,
        ..Stamp::ZERO
    };
    let mut new = users()
        .member("#c", 1, false, false)
        .member("#c", 2, false, false)
        .build();
    new.channels.get_mut("#c").unwrap().created = Stamp {
        wall_ms: 50_000,
        ..Stamp::ZERO
    };
    let hints = [
        mode(1, 1, "#c", vec![op(1, false)]),
        hint(
            2,
            Payload::P10Ops {
                ops: vec![P10Op::Burst {
                    channel: "#c".into(),
                    ts: 50,
                    modes: ChannelModes::default(),
                    members: Vec::new(),
                    bans: Vec::new(),
                }],
            },
        ),
    ];
    assert_eq!(
        statuses(&old, &new, &hints),
        [(sid(1), false, false, None, true, false)]
    );
}

/// A mode from a user who is no member and no granted service names no actor.
#[test]
fn a_non_members_mode_gives_no_actor() {
    let old = users().member("#c", 2, false, false).build();
    let new = users().member("#c", 2, true, false).build();
    assert_eq!(
        statuses(&old, &new, &[mode(1, 1, "#c", vec![op(2, true)])]),
        [(sid(2), true, false, None, false, false)]
    );
    // A service's pseudo-user without `channel.mode` is no actor either.
    let (mut old2, mut new2) = (old.clone(), new.clone());
    with_service(&mut old2, &mut new2, &[Scope::ChannelKick]);
    assert_eq!(
        statuses(&old2, &new2, &[mode(1, 3, "#c", vec![op(2, true)])]),
        [(sid(2), true, false, None, false, false)]
    );
    // With `channel.mode` it is, though not a member.
    let (mut old3, mut new3) = (old, new);
    with_service(&mut old3, &mut new3, &[Scope::ChannelMode]);
    assert_eq!(
        statuses(&old3, &new3, &[mode(1, 3, "#c", vec![op(2, true)])]),
        [(sid(2), true, false, Some(sid(3)), false, false)]
    );
}

/// A pseudo-user's act on the grant's authority (`Source::PseudoAct`) names the pseudo-user.
#[test]
fn pseudo_act_names_the_pseudo_user() {
    let old = users().member("#c", 2, false, false).build();
    let new = users().member("#c", 2, true, false).build();
    for act in [
        ServiceAct::Mode {
            channel: "#c".into(),
            changes: vec![op(2, true)],
        },
        ServiceAct::OpMode {
            channel: "#c".into(),
            changes: vec![op(2, true)],
        },
    ] {
        assert_eq!(
            statuses(&old, &new, &[service_act(1, Some(3), act)]),
            [(sid(2), true, false, Some(sid(3)), false, false)]
        );
    }
}

/// `-o+o` in one update changes nothing, so no event, as before.
#[test]
fn deop_then_op_gives_no_event() {
    let old = users()
        .member("#c", 1, true, false)
        .member("#c", 2, true, false)
        .build();
    let hints = [mode(1, 1, "#c", vec![op(2, false), op(2, true)])];
    assert!(statuses(&old, &old, &hints).is_empty());
}

/// `was_voice` (and `was_op`) carry the status before the change: a voiced member opped keeps its voice.
#[test]
fn previous_status_is_kept_across_op() {
    let old = users()
        .member("#c", 1, true, false)
        .member("#c", 2, false, true)
        .build();
    let new = users()
        .member("#c", 1, true, false)
        .member("#c", 2, true, true)
        .build();
    assert_eq!(
        statuses(&old, &new, &[mode(1, 1, "#c", vec![op(2, true)])]),
        [(sid(2), true, true, Some(sid(1)), false, true)]
    );
    // A deop.
    assert_eq!(
        statuses(&new, &old, &[mode(1, 1, "#c", vec![op(2, false)])]),
        [(sid(2), false, true, Some(sid(1)), true, true)]
    );
}

/// A rejoin in the same update drops an earlier actor: the new membership's status came with its join.
#[test]
fn rejoin_drops_an_earlier_actor() {
    let old = users()
        .member("#c", 1, true, false)
        .member("#c", 2, false, false)
        .build();
    let new = users()
        .member("#c", 1, true, false)
        .member("#c", 2, true, false)
        .build();
    let hints = [
        mode(1, 1, "#c", vec![op(2, true)]),
        hint(
            2,
            Payload::ChannelJoin {
                session: sid(2),
                channel: "#c".into(),
                key: None,
            },
        ),
    ];
    assert_eq!(
        statuses(&old, &new, &hints),
        [(sid(2), true, false, None, false, false)]
    );
}
