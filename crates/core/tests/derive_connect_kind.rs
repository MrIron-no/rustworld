//! The kind of each derived `UserConnected` (crate docs of `derive`, "Connect kinds"): GNUWorld's tell of a client's
//! `NICK` from a net burst (`OnNick` with `isBursting()`), told from the ircu3 events that introduced the user and,
//! for a P10 `NICK`, from the applied state of its server before the update.

#![allow(clippy::unwrap_used)]

mod common;

use ircu3_core::event::{Event, Payload};
use ircu3_core::p10::{
    ClientNumeric, ForeignServer, ForeignUser, P10Config, P10Op, ServerFlags, ServerNumeric,
};
use ircu3_core::state::{AccountMeta, UserModes};
use rustworld_core::derive::{derive, derive_live};
use rustworld_core::{ConnectKind, NetEvent};
use rustworld_mesh::testkit::{StateBuilder, sid};
use rustworld_mesh::{SessionId, State};

use common::*;

/// The mesh's own P10 numeric in these tests (the border).
const BORDER: u16 = 1;

/// The `(session, nick, kind)` of each `UserConnected` in `events`.
fn connects(events: Vec<NetEvent>) -> Vec<(SessionId, String, ConnectKind)> {
    events
        .into_iter()
        .filter_map(|e| match e {
            NetEvent::UserConnected {
                session,
                nick,
                kind,
            } => Some((session, nick, kind)),
            _ => None,
        })
        .collect()
}

fn kinds(old: &State, new: &State, hints: &[Event]) -> Vec<(SessionId, ConnectKind)> {
    connects(derive(old, new, hints))
        .into_iter()
        .map(|(s, _, k)| (s, k))
        .collect()
}

fn introduce(session: u128, nick: &str, p: impl FnOnce(SessionId, String) -> Payload) -> Payload {
    p(sid(session), nick.to_owned())
}

/// A mesh client connect among the hints is live; a user the update brings without one (a `Merge` of a heal, which
/// carries the far side's users in its side states and replays no connect) is a burst, as is one no hint accounts for.
#[test]
fn a_mesh_connect_is_live_and_a_heal_is_a_burst() {
    let old = StateBuilder::new()
        .user(1, "a", "i", "h", "10.0.0.1")
        .build();
    let new = StateBuilder::new()
        .user(1, "a", "i", "h", "10.0.0.1")
        .user(2, "b", "i", "h", "10.0.0.2")
        .user(3, "c", "i", "h", "10.0.0.3")
        .build();
    let hints = [
        hint(
            1,
            Payload::UserConnect {
                session: sid(2),
                nick: "b".into(),
                ident: "i".into(),
                host: "h".into(),
            },
        ),
        hint(2, Payload::Merge { sides: Vec::new() }),
    ];
    assert_eq!(
        kinds(&old, &new, &hints),
        [(sid(2), ConnectKind::Live), (sid(3), ConnectKind::Burst)]
    );
    assert_eq!(
        kinds(&old, &new, &[]),
        [(sid(2), ConnectKind::Burst), (sid(3), ConnectKind::Burst)]
    );
}

/// `UserRegister`, `UserIntroduce` and `HydraIntroduce` (a service member's pseudo-users and Hydra sessions too) are
/// live connects.
#[test]
fn every_mesh_introduction_is_live() {
    let old = StateBuilder::new().build();
    let new = StateBuilder::new()
        .user(2, "b", "i", "h", "10.0.0.2")
        .user(3, "c", "i", "h", "10.0.0.3")
        .user(4, "d", "i", "h", "10.0.0.4")
        .build();
    let hints = [
        hint(
            1,
            Payload::UserRegister {
                session: sid(2),
                nick: "b".into(),
                ident: "i".into(),
                host: "h".into(),
                realname: String::new(),
                account: None,
                invisible: false,
            },
        ),
        hint(
            2,
            Payload::UserIntroduce {
                session: sid(3),
                nick: "c".into(),
                ident: "i".into(),
                host: "h".into(),
                ip: "10.0.0.3".into(),
                realname: String::new(),
                account: None,
                umodes: UserModes::default(),
                tls: false,
                invisible: false,
                account_id: 0,
                account_flags: 0,
            },
        ),
        hint(
            3,
            Payload::HydraIntroduce {
                session: sid(4),
                nick: "d".into(),
                ident: "i".into(),
                host: "h".into(),
                ip: "10.0.0.4".into(),
                realname: String::new(),
                account: None,
                umodes: UserModes::default(),
                tls: false,
                invisible: false,
                token_hash: [0; 32],
                uplinks: Default::default(),
                account_id: 0,
                account_flags: 0,
            },
        ),
    ];
    assert_eq!(
        kinds(&old, &new, &hints),
        [
            (sid(2), ConnectKind::Live),
            (sid(3), ConnectKind::Live),
            (sid(4), ConnectKind::Live),
        ]
    );
}

/// A connect and a nick change in one update: one `UserConnected`, live, with the final nick. A connect and a quit in
/// one update: no event.
#[test]
fn a_connect_with_a_rename_or_a_quit_in_one_update() {
    let old = StateBuilder::new().build();
    let new = StateBuilder::new()
        .user(2, "final", "i", "h", "10.0.0.2")
        .build();
    let connect = |s: u128, n: &str| {
        introduce(s, n, |session, nick| Payload::UserConnect {
            session,
            nick,
            ident: "i".into(),
            host: "h".into(),
        })
    };
    let hints = [
        hint(1, connect(2, "first")),
        hint(
            2,
            Payload::NickChange {
                session: sid(2),
                nick: "final".into(),
            },
        ),
        hint(3, connect(3, "gone")),
        hint(
            4,
            Payload::UserQuit {
                session: sid(3),
                reason: "bye".into(),
            },
        ),
    ];
    assert_eq!(
        connects(derive(&old, &new, &hints)),
        [(sid(2), "final".to_owned(), ConnectKind::Live)]
    );
}

/// A full update (a rewind): a user no hint accounts for is a correction, a burst (and outside the footprint, so
/// dropped); a hinted connect inside it is live.
#[test]
fn a_full_update_keeps_a_hinted_connect_live() {
    let old = StateBuilder::new().build();
    let new = StateBuilder::new()
        .user(2, "b", "i", "h", "10.0.0.2")
        .user(3, "c", "i", "h", "10.0.0.3")
        .build();
    let hints = [hint(
        1,
        Payload::UserConnect {
            session: sid(2),
            nick: "b".into(),
            ident: "i".into(),
            host: "h".into(),
        },
    )];
    let all: Vec<(SessionId, ConnectKind)> = connects(derive(&old, &new, &hints))
        .into_iter()
        .map(|(s, _, k)| (s, k))
        .collect();
    assert_eq!(
        all,
        [(sid(2), ConnectKind::Live), (sid(3), ConnectKind::Burst)]
    );
    let live: Vec<(SessionId, ConnectKind)> = connects(derive_live(&old, &new, &hints, true))
        .into_iter()
        .map(|(s, _, k)| (s, k))
        .collect();
    assert_eq!(live, [(sid(2), ConnectKind::Live)]);
}

fn foreign(name: &str, uplink: u16, bursting: bool, link_ts: u64) -> ForeignServer {
    ForeignServer {
        name: name.into(),
        uplink: ServerNumeric(uplink),
        hops: 1,
        start_ts: 100,
        link_ts,
        protocol: 10,
        bursting,
        flags: ServerFlags::default(),
        description: String::new(),
    }
}

fn nick(session: u128, server: u16) -> P10Op {
    P10Op::Nick {
        session: sid(session),
        server: ServerNumeric(server),
        numeric: ClientNumeric(u32::try_from(session).unwrap()),
        nick: format!("n{session}"),
        ts: 1,
        ident: "i".into(),
        host: "h".into(),
        ip: "10.0.0.9".into(),
        realname: String::new(),
        invisible: false,
        oper: false,
        umodes: UserModes::default(),
        account: None,
        account_meta: AccountMeta::default(),
    }
}

/// A state with the P10 border (numeric [`BORDER`]) and `servers`, and the P10 users `users` (session, server).
fn p10(servers: &[(u16, ForeignServer)], users: &[(u128, u16)]) -> State {
    let mut b = StateBuilder::new();
    for (s, _) in users {
        b = b.user(*s, &format!("n{s}"), "i", "h", "10.0.0.9");
    }
    let mut state = b.build();
    let mut net = netconfig(1);
    net.p10 = Some(Box::new(P10Config {
        name: "mesh.example".into(),
        numeric: ServerNumeric(BORDER),
        description: String::new(),
        gateway: "gw".into(),
        oper_class: "oper".into(),
        uworld: Vec::new(),
        servers: Vec::new(),
        uplinks: Vec::new(),
        network_features: false,
        network_time: false,
    }));
    state.network = Some(net);
    for (n, s) in servers {
        state.p10.servers.insert(ServerNumeric(*n), s.clone());
    }
    for (s, server) in users {
        state.p10.users.insert(
            sid(*s),
            ForeignUser {
                server: ServerNumeric(*server),
                numeric: ClientNumeric(u32::try_from(*s).unwrap()),
            },
        );
    }
    state
}

fn ops(ops: Vec<P10Op>) -> [Event; 1] {
    [hint(1, Payload::P10Ops { ops })]
}

/// A NICK from a server bursting in `old` is a burst; once its `END_OF_BURST` has applied (an earlier update), a NICK
/// from it is live. A NICK whose server ends its burst in the same update is a burst (the documented safe side).
#[test]
fn p10_nicks_follow_their_servers_burst_in_old() {
    let bursting = [(5, foreign("s5", BORDER, true, 200))];
    let settled = [(5, foreign("s5", BORDER, false, 200))];
    let old = p10(&bursting, &[]);
    let new = p10(&bursting, &[(10, 5)]);
    assert_eq!(
        kinds(&old, &new, &ops(vec![nick(10, 5)])),
        [(sid(10), ConnectKind::Burst)]
    );
    let new = p10(&settled, &[(10, 5)]);
    let eob = P10Op::EndOfBurst {
        numeric: ServerNumeric(5),
    };
    assert_eq!(
        kinds(&old, &new, &ops(vec![eob, nick(10, 5)])),
        [(sid(10), ConnectKind::Burst)]
    );
    let old = p10(&settled, &[]);
    assert_eq!(
        kinds(&old, &new, &ops(vec![nick(10, 5)])),
        [(sid(10), ConnectKind::Live)]
    );
}

/// A server behind a bursting server is a burst for its NICKs, even when itself not bursting; a server unknown in
/// `old` (a new link) is a burst.
#[test]
fn p10_chains_and_unknown_servers() {
    let servers = [
        (5, foreign("s5", BORDER, true, 200)),
        (6, foreign("s6", 5, false, 200)),
    ];
    let old = p10(&servers, &[]);
    let new = p10(&servers, &[(11, 6)]);
    assert_eq!(
        kinds(&old, &new, &ops(vec![nick(11, 6)])),
        [(sid(11), ConnectKind::Burst)]
    );
    let old = p10(&[], &[]);
    let new = p10(&[(7, foreign("s7", BORDER, false, 200))], &[(12, 7)]);
    assert_eq!(
        kinds(&old, &new, &ops(vec![nick(12, 7)])),
        [(sid(12), ConnectKind::Burst)]
    );
}

/// A server split and linked again: in a later update its NICKs are bursts (unknown in `old`); within one update
/// (the same numeric, a new `link_ts` in `new`) also bursts.
#[test]
fn p10_nicks_after_a_squit_and_relink_are_bursts() {
    let settled = [(5, foreign("s5", BORDER, false, 200))];
    let relinked = [(5, foreign("s5", BORDER, false, 300))];
    let squit = P10Op::Squit {
        numeric: ServerNumeric(5),
        reason: "gone".into(),
    };
    // Later update: the squit applied, the server unknown in old.
    let old = p10(&[], &[]);
    let new = p10(&relinked, &[(13, 5)]);
    assert_eq!(
        kinds(&old, &new, &ops(vec![nick(13, 5)])),
        [(sid(13), ConnectKind::Burst)]
    );
    // One update: squit, link again, burst and end it.
    let old = p10(&settled, &[]);
    let link = P10Op::Server {
        numeric: ServerNumeric(5),
        name: "s5".into(),
        uplink: ServerNumeric(BORDER),
        hops: 1,
        start_ts: 100,
        link_ts: 300,
        protocol: 10,
        bursting: true,
        flags: ServerFlags::default(),
        description: String::new(),
    };
    let eob = P10Op::EndOfBurst {
        numeric: ServerNumeric(5),
    };
    assert_eq!(
        kinds(&old, &new, &ops(vec![squit, link, nick(13, 5), eob])),
        [(sid(13), ConnectKind::Burst)]
    );
}
