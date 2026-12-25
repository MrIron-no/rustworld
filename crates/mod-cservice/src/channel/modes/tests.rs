//! `xServer::changeModes`' filter (src/server.cc 2037-2096) against GNUWorld.

use rustworld_mesh::State;
use rustworld_mesh::testkit::StateBuilder;

use super::*;

/// `#c`: alice opped, bob voiced, carol a member; the ban `*!*@Bad.example`; key `key` when `keyed`.
fn net(keyed: bool) -> State {
    let mut s = StateBuilder::new()
        .user(1, "alice", "a", "a.example", "192.0.2.1")
        .user(2, "bob", "b", "b.example", "192.0.2.2")
        .user(3, "carol", "c", "c.example", "192.0.2.3")
        .user(4, "dave", "d", "d.example", "192.0.2.4")
        .member("#c", 1, true, false)
        .member("#c", 2, false, true)
        .member("#c", 3, false, false)
        .ban("#c", "*!*@Bad.example", "x")
        .build();
    if keyed {
        s.channels.get_mut("#c").unwrap().modes.key = Some("key".into());
    }
    s
}

fn filter(net: &State, modes: &str, args: &[&str]) -> Filtered {
    let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
    change_modes(net, net.channels.get("#c").unwrap(), modes, &args)
}

fn send(modes: &str, args: &[&str]) -> Filtered {
    Filtered::Send {
        modes: modes.into(),
        args: args.iter().map(|a| (*a).to_owned()).collect(),
    }
}

/// The flags (group D) and `l` (group C) are never filtered: set or not, they go.
#[test]
fn flags_and_the_limit_always_go() {
    let n = net(false);
    assert_eq!(filter(&n, "+tn-m", &[]), send("+tn-m", &[]));
    assert_eq!(filter(&n, "+l-l", &["5"]), send("+l-l", &["5"]));
}

/// A key (group B): `+k` on a keyed channel refuses the whole change; `-k` on a channel without one is dropped.
#[test]
fn the_key() {
    let n = net(false);
    assert_eq!(filter(&n, "+tk", &["new"]), send("+tk", &["new"]));
    assert_eq!(filter(&n, "+t-k", &["old"]), send("+t", &[]));
    assert_eq!(filter(&n, "-k", &["old"]), Filtered::Nothing);
    let n = net(true);
    assert_eq!(filter(&n, "+tk", &["new"]), Filtered::Refused);
    assert_eq!(filter(&n, "-k+t", &["any"]), send("-k+t", &["any"]));
}

/// `+k` twice on a channel without a key: both checked against the channel as it is, both go.
#[test]
fn each_change_against_the_channel_as_it_is() {
    let n = net(false);
    assert_eq!(filter(&n, "+kk", &["a", "b"]), send("+kk", &["a", "b"]));
}

/// A ban (group A): one there (strcasecmp) is not set again; one not there is not removed.
#[test]
fn the_bans() {
    let n = net(false);
    assert_eq!(
        filter(&n, "+bb", &["*!*@bad.EXAMPLE", "*!*@new.example"]),
        send("+b", &["*!*@new.example"])
    );
    assert_eq!(
        filter(&n, "-bb", &["*!*@bad.example", "*!*@none.example"]),
        send("-b", &["*!*@bad.example"])
    );
    assert_eq!(filter(&n, "+b", &["*!*@bad.example"]), Filtered::Nothing);
}

/// Op and voice (by nick, as a module names them): a nick not on the network or not on the channel refuses the
/// whole change; a member who has the status already is dropped.
#[test]
fn op_and_voice() {
    let n = net(false);
    assert_eq!(
        filter(&n, "+ovo", &["alice", "bob", "carol"]),
        send("+o", &["carol"])
    );
    assert_eq!(
        filter(&n, "-ov", &["ALICE", "bob"]),
        send("-ov", &["ALICE", "bob"])
    );
    assert_eq!(filter(&n, "+to", &["dave"]), Filtered::Refused);
    assert_eq!(filter(&n, "+to", &["nobody"]), Filtered::Refused);
}

/// The signs are written again as `formatModeLines` writes them: one at the start and at each turn.
#[test]
fn the_signs_rewritten() {
    let n = net(false);
    assert_eq!(
        filter(&n, "+t+n-b+m", &["*!*@none.example"]),
        send("+tnm", &[])
    );
    assert_eq!(filter(&n, "t", &[]), send("+t", &[]));
    assert_eq!(filter(&n, "+-", &[]), Filtered::Nothing);
}

/// What GNUWorld's parse would refuse is not this filter's: a letter without its argument and the arguments left over
/// go as they are, and so do `A` and `U`, which the network state does not keep.
#[test]
fn what_the_filter_leaves_alone() {
    let n = net(true);
    assert_eq!(filter(&n, "+tb", &[]), send("+tb", &[]));
    assert_eq!(filter(&n, "+t", &["extra"]), send("+t", &["extra"]));
    assert_eq!(filter(&n, "+AU", &["a", "u"]), send("+AU", &["a", "u"]));
}
