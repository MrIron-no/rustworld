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

/// `A` and `U` go unfiltered: the network state does not keep them.
#[test]
fn a_and_u_unfiltered() {
    let n = net(true);
    assert_eq!(filter(&n, "+AU", &["a", "u"]), send("+AU", &["a", "u"]));
    assert_eq!(filter(&n, "-AU", &["a", "u"]), send("-AU", &["a", "u"]));
}

/// `Channel::parseModes` (src/Channel_modes.cc 112-171): a letter not in the table (`d` and `z` among them, local to a
/// server) refuses the whole change; every letter of the table is known, `R` too.
#[test]
fn the_parse_unknown_letters() {
    let n = net(false);
    for modes in ["+tx", "+d", "+z", "+tq", "+t\u{e9}", "+ \t"] {
        assert_eq!(filter(&n, modes, &[]), Filtered::Refused, "{modes}");
    }
    assert_eq!(filter(&n, "+spmtinrDRcC", &[]), send("+spmtinrDRcC", &[]));
    assert_eq!(filter(&n, "-R", &[]), send("-R", &[]));
}

/// `u` and `M` came with protocol 11: at protocol 10 they refuse the whole change, as GNUWorld's parse on this
/// network (T21). `Z` is accepted (T40, the user's decision of 2026-12-26): the mesh's channels know it.
#[test]
fn the_parse_protocol() {
    let n = net(false);
    assert_eq!(filter(&n, "+tu", &[]), Filtered::Refused);
    assert_eq!(filter(&n, "-M", &[]), Filtered::Refused);
    assert_eq!(filter(&n, "+tZ", &[]), send("+tZ", &[]));
    assert_eq!(filter(&n, "-Z", &[]), send("-Z", &[]));
}

/// A letter that takes an argument and has none refuses the whole change; `-l` takes none.
#[test]
fn the_parse_missing_arguments() {
    let n = net(true);
    for modes in ["+tb", "+l", "+k", "-k", "+A", "-U", "+o", "-v", "+ol"] {
        let args: &[&str] = if modes == "+ol" { &["alice"] } else { &[] };
        assert_eq!(filter(&n, modes, args), Filtered::Refused, "{modes}");
    }
    assert_eq!(filter(&n, "-l", &[]), send("-l", &[]));
}

/// `isValidKey` for `k`, `A` and `U`, set or unset: not empty, no leading `:`, nothing at or below a space, no comma,
/// at most 23 bytes.
#[test]
fn the_parse_keys() {
    let n = net(false);
    let k23 = "k".repeat(23);
    let k24 = "k".repeat(24);
    for key in [":a", "a,b", "a\tb", "a\u{1}b", k24.as_str()] {
        assert_eq!(filter(&n, "+k", &[key]), Filtered::Refused, "{key:?}");
        assert_eq!(filter(&n, "+A", &[key]), Filtered::Refused, "{key:?}");
        assert_eq!(filter(&n, "-U", &[key]), Filtered::Refused, "{key:?}");
    }
    assert_eq!(filter(&n, "+k", &[&k23]), send("+k", &[&k23]));
    assert_eq!(filter(&n, "+k", &["a:b\u{e9}"]), send("+k", &["a:b\u{e9}"]));
    let n = net(true);
    assert_eq!(filter(&n, "-k", &["a,b"]), Filtered::Refused);
}

/// `isValidLimit`: a decimal number from 1 to `INT_MAX`, as `std::from_chars` reads it (no `+`).
#[test]
fn the_parse_limits() {
    let n = net(false);
    for limit in ["0", "-1", "+5", "x", "5x", "2147483648"] {
        assert_eq!(filter(&n, "+l", &[limit]), Filtered::Refused, "{limit:?}");
    }
    assert_eq!(filter(&n, "+l", &["1"]), send("+l", &["1"]));
    assert_eq!(
        filter(&n, "+l", &["2147483647"]),
        send("+l", &["2147483647"])
    );
    assert_eq!(filter(&n, "+l", &["007"]), send("+l", &["007"]));
}

/// A mask (`b`) and a target (`o`, `v`) are one token: not empty, no leading `:`, nothing at or below a space; a target
/// has no comma either.
#[test]
fn the_parse_masks_and_targets() {
    let n = net(false);
    for mask in [":*!*@a", "*!*@a\tb", "*!*@a\u{7}"] {
        assert_eq!(filter(&n, "+b", &[mask]), Filtered::Refused, "{mask:?}");
    }
    assert_eq!(filter(&n, "+b", &["*!*@a,b"]), send("+b", &["*!*@a,b"]));
    for target in [":carol", "carol,bob"] {
        assert_eq!(filter(&n, "+o", &[target]), Filtered::Refused, "{target:?}");
    }
}

/// `xServer::Mode` (src/server.cc 2531-2555): the letters and arguments are one line of words (empty ones skipped),
/// read as groups of `<modes> [<args>...]`; a word left after a group's arguments starts the next group, its sign
/// `+` until it has one. An invalid group refuses the whole change.
#[test]
fn the_parse_groups() {
    let n = net(false);
    assert_eq!(filter(&n, "+t", &["n"]), send("+tn", &[]));
    assert_eq!(filter(&n, "-t", &["m"]), send("-t+m", &[]));
    assert_eq!(filter(&n, "+t", &["-m"]), send("+t-m", &[]));
    assert_eq!(
        filter(&n, "+k", &["key", "l", "5"]),
        send("+kl", &["key", "5"])
    );
    assert_eq!(filter(&n, "+t", &["5"]), Filtered::Refused);
    assert_eq!(filter(&n, "+t", &["extra"]), Filtered::Refused);
    assert_eq!(filter(&n, "+ntk  key", &[]), send("+ntk", &["key"]));
    assert_eq!(filter(&n, "+nt l 5", &[""]), send("+ntl", &["5"]));
    assert_eq!(filter(&n, "", &[]), Filtered::Refused);
    assert_eq!(filter(&n, "  ", &[]), Filtered::Nothing);
}
