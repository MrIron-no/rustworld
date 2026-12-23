//! The kind of each derived `UserConnected` (crate docs of `derive`, "Connect kinds"): GNUWorld's tell of a client's
//! `NICK` from a net burst (`OnNick` with `isBursting()`), told from the ircu3 events that introduced the user.

#![allow(clippy::unwrap_used)]

mod common;

use ircu3_core::event::Payload;
use ircu3_core::p10::{
    ClientNumeric, ForeignServer, ForeignUser, P10Op, ServerFlags, ServerNumeric,
};
use ircu3_core::state::{AccountMeta, UserModes};
use rustworld_core::derive::derive;
use rustworld_core::{ConnectKind, NetEvent};
use rustworld_mesh::testkit::{StateBuilder, sid};
use rustworld_mesh::{SessionId, State};

use common::*;

/// The `(session, kind)` of each `UserConnected` from `old` to `new` with `hints`.
fn connects(
    old: &State,
    new: &State,
    hints: &[ircu3_core::event::Event],
) -> Vec<(SessionId, ConnectKind)> {
    derive(old, new, hints)
        .into_iter()
        .filter_map(|e| match e {
            NetEvent::UserConnected { session, kind, .. } => Some((session, kind)),
            _ => None,
        })
        .collect()
}

/// A mesh client connect among the hints is live; a user the update brings without one (a `Merge` of a heal, which
/// carries the far side's users in its side states and replays no connect) is a burst.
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
        connects(&old, &new, &hints),
        [(sid(2), ConnectKind::Live), (sid(3), ConnectKind::Burst)]
    );
    // No hint at all (a correction): a burst.
    assert_eq!(
        connects(&old, &new, &[]),
        [(sid(2), ConnectKind::Burst), (sid(3), ConnectKind::Burst)]
    );
}

fn server(numeric: u16, uplink: u16, bursting: bool) -> P10Op {
    P10Op::Server {
        numeric: ServerNumeric(numeric),
        name: format!("s{numeric}.example"),
        uplink: ServerNumeric(uplink),
        hops: 1,
        start_ts: 0,
        link_ts: 0,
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

/// P10 `NICK` introductions: from a bursting server (or one behind a bursting server) a burst; from a server past its
/// `END_OF_BURST` live, also when the end of burst comes earlier in the same update.
#[test]
fn p10_nicks_are_live_unless_their_server_is_bursting() {
    let mut old = StateBuilder::new().build();
    let linked = ForeignServer {
        name: "old.example".into(),
        uplink: ServerNumeric(1),
        hops: 1,
        start_ts: 0,
        link_ts: 0,
        protocol: 10,
        bursting: false,
        flags: ServerFlags::default(),
        description: String::new(),
    };
    old.p10.servers.insert(ServerNumeric(5), linked);
    let mut new = StateBuilder::new()
        .user(10, "n10", "i", "h", "10.0.0.9")
        .user(11, "n11", "i", "h", "10.0.0.9")
        .user(12, "n12", "i", "h", "10.0.0.9")
        .user(13, "n13", "i", "h", "10.0.0.9")
        .build();
    for s in [10u128, 11, 12, 13] {
        new.p10.users.insert(
            sid(s),
            ForeignUser {
                server: ServerNumeric(5),
                numeric: ClientNumeric(u32::try_from(s).unwrap()),
            },
        );
    }
    let ops = vec![
        // A live NICK from a linked server.
        nick(10, 5),
        // A server links and bursts, with a server behind it.
        server(6, 1, true),
        server(7, 6, false),
        nick(11, 6),
        nick(12, 7),
        P10Op::EndOfBurst {
            numeric: ServerNumeric(6),
        },
        // After its end of burst, a NICK from it is live.
        nick(13, 6),
    ];
    let hints = [hint(1, Payload::P10Ops { ops })];
    assert_eq!(
        connects(&old, &new, &hints),
        [
            (sid(10), ConnectKind::Live),
            (sid(11), ConnectKind::Burst),
            (sid(12), ConnectKind::Burst),
            (sid(13), ConnectKind::Live),
        ]
    );
}
