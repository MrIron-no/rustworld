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
    with_service_user(old, new, 3, scopes);
}

/// Server 9 as a service member whose grant holds `scopes`; user `pseudo` is its pseudo-user in both states.
fn with_service_user(old: &mut State, new: &mut State, pseudo: u128, scopes: &[Scope]) {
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
        s.users.get_mut(&sid(pseudo)).unwrap().owner = OriginId {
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

    // An oper's CLEARMODE after a member's deop wipes the actor.
    let old = users()
        .oper(1, "admin")
        .member("#c", 1, true, false)
        .member("#c", 2, true, false)
        .build();
    let new = users()
        .oper(1, "admin")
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

/// A service's mode with the channel's timestamp (rules 2 `ModeTs`, `OpModeTs`) credits the pseudo-user as its plain
/// `Mode` and `OpMode` do, and the server for a server's act.
#[test]
fn mode_with_a_timestamp_credits_as_a_mode() {
    let old = users().member("#c", 2, false, false).build();
    let new = users().member("#c", 2, true, false).build();
    for by in [Some(3), None] {
        for act in [
            ServiceAct::ModeTs {
                channel: "#c".into(),
                changes: vec![op(2, true)],
                ts: 1,
            },
            ServiceAct::OpModeTs {
                channel: "#c".into(),
                changes: vec![op(2, true)],
                ts: 0,
            },
        ] {
            assert_eq!(
                statuses(&old, &new, &[service_act(1, by, act)]),
                [(sid(2), true, false, by.map(sid), false, false)]
            );
        }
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

fn voice(target: u128, on: bool) -> ModeChange {
    ModeChange::Voice {
        target: sid(target),
        on,
    }
}

fn clearmode(seq: u64, session: u128, modes: &str) -> Event {
    hint(
        seq,
        Payload::ClearMode {
            session: sid(session),
            channel: "#c".into(),
            modes: modes.into(),
        },
    )
}

/// 1 an op and 2 a plain member of `#c`, each with 3's status before and after.
fn third(was: (bool, bool), is: (bool, bool)) -> (State, State) {
    let old = users()
        .member("#c", 1, true, false)
        .member("#c", 2, false, false)
        .member("#c", 3, was.0, was.1)
        .build();
    let new = users()
        .member("#c", 1, true, false)
        .member("#c", 2, false, false)
        .member("#c", 3, is.0, is.1)
        .build();
    (old, new)
}

/// A later mode that ircu3 refused (a plain member's `-o`) does not take the credit from the op that happened.
#[test]
fn a_refused_mode_does_not_take_the_credit() {
    let (old, new) = third((false, false), (true, false));
    let hints = [
        mode(1, 1, "#c", vec![op(3, true)]),
        mode(2, 2, "#c", vec![op(3, false)]),
    ];
    assert_eq!(
        statuses(&old, &new, &hints),
        [(sid(3), true, false, Some(sid(1)), false, false)]
    );
    // Nor a P10 server's that ircu3 refused (an unknown server): the agreement holds for every source.
    let server = hint(
        2,
        Payload::P10Ops {
            ops: vec![P10Op::Mode {
                by: P10Source::Server(ServerNumeric(5)),
                channel: "#c".into(),
                changes: vec![op(3, false)],
                ts: None,
            }],
        },
    );
    assert_eq!(
        statuses(&old, &new, &[hints[0].clone(), server]),
        [(sid(3), true, false, Some(sid(1)), false, false)]
    );
}

/// A later mode that changed nothing (`+v` on a member already voiced) does not take the credit.
#[test]
fn a_no_op_mode_does_not_take_the_credit() {
    let (old, new) = third((false, true), (true, true));
    let hints = [
        mode(1, 1, "#c", vec![op(3, true)]),
        mode(2, 2, "#c", vec![voice(3, true)]),
    ];
    assert_eq!(
        statuses(&old, &new, &hints),
        [(sid(3), true, true, Some(sid(1)), false, true)]
    );
}

/// Among the modes that agree with the outcome, the last one wins: `+o`, `-o`, `+o` by another op names the last.
#[test]
fn the_last_change_that_happened_wins() {
    let old = users()
        .member("#c", 1, true, false)
        .member("#c", 2, true, false)
        .member("#c", 3, false, false)
        .build();
    let new = users()
        .member("#c", 1, true, false)
        .member("#c", 2, true, false)
        .member("#c", 3, true, false)
        .build();
    let hints = [
        mode(1, 1, "#c", vec![op(3, true)]),
        mode(2, 1, "#c", vec![op(3, false)]),
        mode(3, 2, "#c", vec![op(3, true)]),
    ];
    assert_eq!(
        statuses(&old, &new, &hints),
        [(sid(3), true, false, Some(sid(2)), false, false)]
    );
}

/// Among the changes that happened, an op's (or a granted service's) is preferred over a plain member's: a real op's
/// `+o` and a plain member's redundant `+o` of the same target in one update name the op, in either order.
#[test]
fn an_ops_change_is_preferred_over_a_plain_members() {
    let (old, new) = third((false, false), (true, false));
    for hints in [
        [
            mode(1, 1, "#c", vec![op(3, true)]),
            mode(2, 2, "#c", vec![op(3, true)]),
        ],
        [
            mode(1, 2, "#c", vec![op(3, true)]),
            mode(2, 1, "#c", vec![op(3, true)]),
        ],
    ] {
        assert_eq!(
            statuses(&old, &new, &hints),
            [(sid(3), true, false, Some(sid(1)), false, false)]
        );
    }
    // A service granted `channel.mode` (not a member, user 4) is preferred over a plain member too.
    let with_four = |target_op: bool| {
        users()
            .user(4, "x", "i", "h", "10.0.0.4")
            .member("#c", 1, true, false)
            .member("#c", 2, false, false)
            .member("#c", 3, target_op, false)
            .build()
    };
    let (mut old2, mut new2) = (with_four(false), with_four(true));
    with_service_user(&mut old2, &mut new2, 4, &[Scope::ChannelMode]);
    let hints = [
        mode(1, 4, "#c", vec![op(3, true)]),
        mode(2, 2, "#c", vec![op(3, true)]),
    ];
    assert_eq!(
        statuses(&old2, &new2, &hints),
        [(sid(3), true, false, Some(sid(4)), false, false)]
    );
    // Between two plain members the last still wins.
    let hints = [
        mode(1, 2, "#c", vec![op(3, true)]),
        mode(2, 3, "#c", vec![op(3, true)]),
    ];
    assert_eq!(
        statuses(&old, &new, &hints),
        [(sid(3), true, false, Some(sid(3)), false, false)]
    );
}

/// Op and voice changed by different users: `by` is the op's actor, in either order; a voice change alone names
/// the voice's.
#[test]
fn an_op_change_names_the_op_actor_over_the_voice_actor() {
    let (old, new) = third((false, false), (true, true));
    for hints in [
        [
            mode(1, 1, "#c", vec![op(3, true)]),
            mode(2, 2, "#c", vec![voice(3, true)]),
        ],
        [
            mode(1, 2, "#c", vec![voice(3, true)]),
            mode(2, 1, "#c", vec![op(3, true)]),
        ],
    ] {
        assert_eq!(
            statuses(&old, &new, &hints),
            [(sid(3), true, true, Some(sid(1)), false, false)]
        );
    }
    let (old, new) = third((false, false), (false, true));
    assert_eq!(
        statuses(&old, &new, &[mode(1, 2, "#c", vec![voice(3, true)])]),
        [(sid(3), false, true, Some(sid(2)), false, false)]
    );
}

/// A `CLEARMODE` wipes only the actors of the letters it clears: `b` keeps both, `v` keeps the op's, `o` the
/// voice's, from every source.
#[test]
fn clearmode_wipes_only_its_letters() {
    let (old, new) = third((false, false), (true, false));
    let opped = [(sid(3), true, false, Some(sid(1)), false, false)];
    let p10 = |modes: &str| {
        hint(
            2,
            Payload::P10Ops {
                ops: vec![P10Op::ClearMode {
                    by: P10Source::Server(ServerNumeric(5)),
                    channel: "#c".into(),
                    modes: modes.into(),
                }],
            },
        )
    };
    let service = |modes: &str| {
        service_act(
            2,
            None,
            ServiceAct::ClearMode {
                channel: "#c".into(),
                modes: modes.into(),
            },
        )
    };
    let plus_o = mode(1, 1, "#c", vec![op(3, true)]);
    for clear in [p10("b"), service("b"), service("v"), service("bv")] {
        assert_eq!(statuses(&old, &new, &[plus_o.clone(), clear]), opped,);
    }
    // An oper's mesh CLEARMODE b keeps it too.
    let (mut o_old, mut o_new) = (old.clone(), new.clone());
    for s in [&mut o_old, &mut o_new] {
        s.users = users().oper(1, "admin").build().users;
    }
    assert_eq!(
        statuses(&o_old, &o_new, &[plus_o.clone(), clearmode(2, 1, "b")]),
        opped
    );
    // `o` wipes the op's.
    assert_eq!(
        statuses(&old, &new, &[plus_o, service("o")]),
        [(sid(3), true, false, None, false, false)]
    );
    // `o` keeps a voice's actor.
    let (old, new) = third((false, false), (false, true));
    assert_eq!(
        statuses(
            &old,
            &new,
            &[mode(1, 1, "#c", vec![voice(3, true)]), service("o")]
        ),
        [(sid(3), false, true, Some(sid(1)), false, false)]
    );
}

/// A `CLEARMODE` from a user who may not force modes (no oper, no service granted `channel.clearmode`) was refused
/// by ircu3 and wipes nothing; an oper's does.
#[test]
fn a_refused_clearmode_wipes_nothing() {
    let (old, new) = third((false, false), (true, false));
    let plus_o = mode(1, 1, "#c", vec![op(3, true)]);
    assert_eq!(
        statuses(&old, &new, &[plus_o.clone(), clearmode(2, 2, "o")]),
        [(sid(3), true, false, Some(sid(1)), false, false)]
    );
    let p10 = hint(
        2,
        Payload::P10Ops {
            ops: vec![P10Op::ClearMode {
                by: P10Source::User(sid(2)),
                channel: "#c".into(),
                modes: "o".into(),
            }],
        },
    );
    assert_eq!(
        statuses(&old, &new, &[plus_o.clone(), p10.clone()]),
        [(sid(3), true, false, Some(sid(1)), false, false)]
    );
    // User 2 an oper in `new`: accepted, as for a kill.
    let (mut o_old, mut o_new) = (old.clone(), new.clone());
    o_new.users = users().oper(2, "admin").build().users;
    for clear in [clearmode(2, 2, "o"), p10] {
        assert_eq!(
            statuses(&o_old, &o_new, &[plus_o.clone(), clear]),
            [(sid(3), true, false, None, false, false)]
        );
    }
    // A pseudo-user of a service granted `channel.clearmode`.
    with_service(&mut o_old, &mut o_new, &[Scope::ChannelClearmode]);
    o_new.users.get_mut(&sid(2)).unwrap().oper = None;
    assert_eq!(
        statuses(&o_old, &o_new, &[plus_o, clearmode(2, 3, "o")]),
        [(sid(3), true, false, None, false, false)]
    );
}
