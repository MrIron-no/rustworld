//! Tests of the connection-limit engine: matching, counting and the decisions it makes.

use std::collections::BTreeSet;
use std::sync::{Arc, OnceLock};

use rustworld_core::Scope;
use rustworld_mesh::testkit::StateBuilder;
use rustworld_mesh::{Outcome, State};

use super::*;
use crate::store::{NewGline, Settings};

const URL: &str = " https://example.net/clones";

fn config() -> Config {
    Config::parse(
        &toml::from_str(&format!(
            r##"
nick = "uworld"
ident = "uworld"
host = "uworld.example.net"
realname = "Oper services"
channels = ["#opers"]
msgchan = "#opers"
excess_report_interval = "5m"
url_excessive_conn = "{URL}"
"##
        ))
        .unwrap(),
    )
    .unwrap()
}

/// An active group counted per IPv4 /32 and IPv6 /64, without flags.
fn group(id: i32, name: &str, max_clones: i32, max_ident: i32) -> LimitGroup {
    LimitGroup {
        id,
        name: name.to_owned(),
        email: None,
        clone_cidr_v4: 32,
        clone_cidr_v6: 64,
        max_clones,
        max_ident,
        force_count: false,
        gline_unidented: false,
        active: true,
        no_gline: false,
        is_group: false,
        added_by: None,
        added_at: None,
        modified_by: None,
        modified_at: None,
    }
}

/// Limit tables of `groups` and `blocks` (cidr, group id), the blocks ordered as the store orders them.
fn tables(groups: Vec<LimitGroup>, blocks: &[(&str, i32)]) -> Snapshot {
    let mut netblocks: Vec<Netblock> = blocks
        .iter()
        .map(|(c, g)| Netblock {
            cidr: Cidr::parse(c).unwrap(),
            group_id: *g,
            added_by: None,
            added_at: None,
        })
        .collect();
    netblocks.sort_by(|a, b| {
        b.cidr
            .bits()
            .cmp(&a.cidr.bits())
            .then_with(|| a.cidr.cmp(&b.cidr))
    });
    Snapshot {
        limit_groups: groups.into_iter().map(|g| (g.id, g)).collect(),
        netblocks,
        ..Snapshot::default()
    }
}

/// Users (session, nick, ident, ip), all connected at `connected_ms` (unix ms).
fn state_at(users: &[(u128, &str, &str, &str)], connected_ms: u64) -> State {
    let mut b = StateBuilder::new();
    for (s, nick, ident, ip) in users {
        b = b.user(*s, nick, ident, "h.example", ip);
    }
    let mut state = b.build();
    for u in state.users.values_mut() {
        u.connected_ms = connected_ms;
    }
    state
}

/// Users (session, nick, ident, ip) that connected just now.
fn state(users: &[(u128, &str, &str, &str)]) -> State {
    state_at(users, NOW)
}

fn net(users: &[(u128, &str, &str, &str)]) -> NetQuery {
    NetQuery::new(Arc::new(state(users)))
}

fn net_at(users: &[(u128, &str, &str, &str)], connected_ms: u64) -> NetQuery {
    NetQuery::new(Arc::new(state_at(users, connected_ms)))
}

/// The monotonic instant `ms` after a fixed start.
fn at(ms: u64) -> Instant {
    static START: OnceLock<Instant> = OnceLock::new();
    *START.get_or_init(Instant::now) + Duration::from_millis(ms)
}

fn check(key: u64, nick: &str, ident: &str, ip: &str) -> RegCheck {
    RegCheck {
        key,
        nick: nick.to_owned(),
        ident: ident.to_owned(),
        ip: ip.parse().unwrap(),
        host: ip.to_owned(),
        account: None,
        realname: String::new(),
    }
}

/// The wall clock of the tests (unix ms).
const NOW: u64 = 1_000_000_000;

fn deny_clones(ip: &str) -> CheckAnswer {
    CheckAnswer::Deny(format!("Connection limit exceeded from {ip}{URL}"))
}

/// The answer to one check at [`NOW`] from a fresh engine.
fn answer(t: &Snapshot, n: &NetQuery, c: &RegCheck) -> CheckAnswer {
    Limits::default().on_check(c, n, t, &config(), at(0))
}

#[test]
fn per_ip_limit_ipv4() {
    let t = tables(vec![group(1, "default32", 3, 10)], &[("0.0.0.0/0", 1)]);
    let n = net(&[
        (1, "a", "a", "10.0.0.1"),
        (2, "b", "b", "10.0.0.1"),
        (3, "c", "c", "10.0.0.1"),
    ]);
    assert_eq!(
        answer(&t, &n, &check(1, "d", "d", "10.0.0.1")),
        deny_clones("10.0.0.1")
    );
    assert_eq!(
        answer(&t, &n, &check(1, "d", "d", "10.0.0.2")),
        CheckAnswer::Allow
    );
    let two = net(&[(1, "a", "a", "10.0.0.1"), (2, "b", "b", "10.0.0.1")]);
    assert_eq!(
        answer(&t, &two, &check(1, "d", "d", "10.0.0.1")),
        CheckAnswer::Allow
    );
}

#[test]
fn per_ip_limit_ipv6_counts_the_64() {
    let t = tables(vec![group(1, "default64", 2, 10)], &[("::/0", 1)]);
    let n = net(&[(1, "a", "a", "2001:db8::1"), (2, "b", "b", "2001:db8::2")]);
    assert_eq!(
        answer(&t, &n, &check(1, "d", "d", "2001:db8::ffff")),
        deny_clones("2001:db8::ffff")
    );
    assert_eq!(
        answer(&t, &n, &check(1, "d", "d", "2001:db8:0:1::1")),
        CheckAnswer::Allow
    );
}

#[test]
fn per_cidr_group_limit() {
    let mut g = group(1, "isp", 3, 10);
    g.clone_cidr_v4 = 24;
    let t = tables(vec![g], &[("10.0.0.0/8", 1)]);
    let n = net(&[
        (1, "a", "a", "10.1.1.1"),
        (2, "b", "b", "10.1.1.2"),
        (3, "c", "c", "10.1.1.3"),
    ]);
    assert_eq!(
        answer(&t, &n, &check(1, "d", "d", "10.1.1.4")),
        deny_clones("10.1.1.4")
    );
    assert_eq!(
        answer(&t, &n, &check(1, "d", "d", "10.1.2.1")),
        CheckAnswer::Allow
    );
}

#[test]
fn is_group_counts_all_its_netblocks_together() {
    let mut g = group(1, "corp", 3, 10);
    g.is_group = true;
    let t = tables(vec![g], &[("10.0.0.0/24", 1), ("192.168.0.0/24", 1)]);
    let n = net(&[
        (1, "a", "a", "10.0.0.1"),
        (2, "b", "b", "10.0.0.2"),
        (3, "c", "c", "192.168.0.1"),
    ]);
    assert_eq!(
        answer(&t, &n, &check(1, "d", "d", "192.168.0.5")),
        deny_clones("192.168.0.5")
    );
    assert_eq!(
        answer(&t, &n, &check(1, "d", "d", "172.16.0.1")),
        CheckAnswer::Allow
    );
}

#[test]
fn ident_excess_is_not_refused_at_check_time() {
    let t = tables(vec![group(1, "default32", 10, 2)], &[("0.0.0.0/0", 1)]);
    let n = net(&[(1, "a", "Bob", "10.0.0.1"), (2, "b", "bob", "10.0.0.1")]);
    let mut l = Limits::default();
    assert_eq!(
        l.on_check(&check(1, "d", "BOB", "10.0.0.1"), &n, &t, &config(), at(0)),
        CheckAnswer::Allow
    );
    assert!(l.take_reports().is_empty());
}

#[test]
fn ident_limit_ignores_ascii_case() {
    let t = tables(vec![group(1, "default32", 10, 2)], &[("0.0.0.0/0", 1)]);
    let n = net(&[
        (1, "a", "Bob", "10.0.0.1"),
        (2, "b", "bob", "10.0.0.1"),
        (3, "c", "BOB", "10.0.0.1"),
        (4, "d", "alice", "10.0.0.1"),
    ]);
    let masks = |session| -> Vec<String> {
        connect(&mut Limits::default(), &n, &t, session, 0)
            .into_iter()
            .map(|g| g.mask)
            .collect()
    };
    assert_eq!(masks(3), ["BOB@10.0.0.1/32"]);
    assert!(masks(4).is_empty());
}

#[test]
fn unidented_clients_are_never_refused() {
    let mut g = group(1, "strict", 10, 10);
    g.gline_unidented = true;
    let t = tables(
        vec![g, group(2, "lax", 10, 10)],
        &[("10.0.0.0/8", 1), ("0.0.0.0/0", 2)],
    );
    let n = net(&[]);
    let mut l = Limits::default();
    assert_eq!(
        l.on_check(&check(1, "d", "~d", "10.0.0.1"), &n, &t, &config(), at(0)),
        CheckAnswer::Allow
    );
    assert!(l.take_reports().is_empty());
}

#[test]
fn counting_prefix_wider_than_the_netblock_counts_only_the_netblock() {
    let mut g = group(1, "isp", 2, 10);
    g.clone_cidr_v4 = 16;
    let t = tables(vec![g], &[("10.1.1.0/24", 1)]);
    // 10.1.2.1 is in the same /16 but outside the netblock: not this group's client.
    let n = net(&[(1, "a", "a", "10.1.1.1"), (2, "b", "b", "10.1.2.1")]);
    assert_eq!(
        answer(&t, &n, &check(1, "d", "d", "10.1.1.2")),
        CheckAnswer::Allow
    );
    let full = net(&[
        (1, "a", "a", "10.1.1.1"),
        (2, "b", "b", "10.1.2.1"),
        (3, "c", "c", "10.1.1.3"),
    ]);
    assert_eq!(
        answer(&t, &full, &check(1, "d", "d", "10.1.1.2")),
        deny_clones("10.1.1.2")
    );
    // The sibling is not counted after connecting either.
    assert!(connect(&mut Limits::default(), &n, &t, 1, 0).is_empty());
}

#[test]
fn auto_gline_covers_the_counted_netblock_not_the_wider_prefix() {
    let mut g = group(1, "isp", 1, 10);
    g.clone_cidr_v4 = 16;
    let t = tables(vec![g], &[("10.1.1.0/24", 1)]);
    let n = net(&[(1, "a", "a", "10.1.1.1"), (2, "b", "b", "10.1.1.2")]);
    let masks: Vec<String> = connect(&mut Limits::default(), &n, &t, 2, 0)
        .into_iter()
        .map(|g| g.mask)
        .collect();
    assert_eq!(masks, ["*@10.1.1.0/24"]);
}

#[test]
fn counting_names_the_prefix_and_counts_the_narrower_block() {
    let mut wide = group(1, "wide", 5, 5);
    wide.clone_cidr_v4 = 16;
    let mut whole = group(2, "whole", 5, 5);
    whole.is_group = true;
    let t = tables(
        vec![wide, whole],
        &[
            ("10.1.1.0/24", 1),
            ("172.16.0.0/24", 2),
            ("172.17.0.0/24", 2),
        ],
    );
    let at = |addr: &str| {
        let ip: IpAddr = addr.parse().unwrap();
        let m = matching(ip, &t)[0];
        counting(&m, ip, &t).unwrap()
    };
    assert_eq!(
        at("10.1.1.1"),
        Counting {
            area: Area::Block(Cidr::parse("10.1.1.0/24").unwrap()),
            label: "10.1.0.0/16".to_owned(),
            counted: "10.1.1.0/24".to_owned(),
        }
    );
    assert_eq!(
        at("172.17.0.1"),
        Counting {
            area: Area::Group(vec![
                Cidr::parse("172.16.0.0/24").unwrap(),
                Cidr::parse("172.17.0.0/24").unwrap(),
            ]),
            label: "172.17.0.0/24".to_owned(),
            counted: "172.17.0.0/24".to_owned(),
        }
    );
}

#[test]
fn narrowest_active_block_wins() {
    // The /16 allows 10; the /8 only 1. The narrower block decides.
    let t = tables(
        vec![group(1, "narrow", 10, 10), group(2, "wide", 1, 10)],
        &[("10.1.0.0/16", 1), ("10.0.0.0/8", 2)],
    );
    let n = net(&[(1, "a", "a", "10.1.1.1")]);
    assert_eq!(
        answer(&t, &n, &check(1, "d", "d", "10.1.1.1")),
        CheckAnswer::Allow
    );
    let names = |ip: &str| -> Vec<String> {
        matching(ip.parse().unwrap(), &t)
            .iter()
            .map(|m| m.group.name.clone())
            .collect()
    };
    assert_eq!(names("10.1.1.1"), ["narrow"]);
    assert_eq!(names("10.2.1.1"), ["wide"]);
    // With the /16 inactive, the /8 applies.
    let mut narrow = group(1, "narrow", 10, 10);
    narrow.active = false;
    let t = tables(
        vec![narrow, group(2, "wide", 1, 10)],
        &[("10.1.0.0/16", 1), ("10.0.0.0/8", 2)],
    );
    assert_eq!(
        answer(&t, &n, &check(1, "d", "d", "10.1.1.1")),
        deny_clones("10.1.1.1")
    );
}

#[test]
fn force_count_wider_block_also_applies() {
    let mut wide = group(2, "wide", 2, 10);
    wide.clone_cidr_v4 = 24;
    wide.force_count = true;
    let blocks = [("10.1.0.0/16", 1), ("10.0.0.0/8", 2)];
    let t = tables(vec![group(1, "narrow", 10, 10), wide.clone()], &blocks);
    let n = net(&[(1, "a", "a", "10.1.1.1"), (2, "b", "b", "10.1.1.2")]);
    assert_eq!(
        answer(&t, &n, &check(1, "d", "d", "10.1.1.3")),
        deny_clones("10.1.1.3")
    );
    // Without force_count the narrow block alone decides.
    wide.force_count = false;
    let t2 = tables(vec![group(1, "narrow", 10, 10), wide.clone()], &blocks);
    assert_eq!(
        answer(&t2, &n, &check(1, "d", "d", "10.1.1.3")),
        CheckAnswer::Allow
    );
    // A force_count block counting by the same prefix as the narrow block is already counted there.
    wide.force_count = true;
    wide.clone_cidr_v4 = 32;
    let n3 = net(&[(1, "a", "a", "10.1.1.3"), (2, "b", "b", "10.1.1.3")]);
    let t3 = tables(vec![group(1, "narrow", 10, 10), wide], &blocks);
    assert_eq!(
        answer(&t3, &n3, &check(1, "d", "d", "10.1.1.3")),
        CheckAnswer::Allow
    );
}

#[test]
fn inactive_groups_are_ignored() {
    let mut g = group(1, "off", 1, 1);
    g.active = false;
    let t = tables(vec![g], &[("0.0.0.0/0", 1)]);
    let n = net(&[(1, "a", "a", "10.0.0.1")]);
    assert_eq!(
        answer(&t, &n, &check(1, "d", "a", "10.0.0.1")),
        CheckAnswer::Allow
    );
    assert!(matching("10.0.0.1".parse().unwrap(), &t).is_empty());
}

#[test]
fn pending_checks_count_until_done() {
    let t = tables(vec![group(1, "default32", 2, 10)], &[("0.0.0.0/0", 1)]);
    let n = net(&[]);
    let cfg = config();
    let mut l = Limits::default();
    assert_eq!(
        l.on_check(&check(1, "a", "a", "10.0.0.1"), &n, &t, &cfg, at(0)),
        CheckAnswer::Allow
    );
    assert_eq!(
        l.on_check(&check(2, "b", "b", "10.0.0.1"), &n, &t, &cfg, at(0)),
        CheckAnswer::Allow
    );
    assert_eq!(
        l.on_check(&check(3, "c", "c", "10.0.0.1"), &n, &t, &cfg, at(0)),
        deny_clones("10.0.0.1")
    );
    assert_eq!(l.pending().len(), 2);
    l.on_check_done(1);
    assert_eq!(
        l.on_check(&check(4, "d", "d", "10.0.0.1"), &n, &t, &cfg, at(0)),
        CheckAnswer::Allow
    );
    assert_eq!(l.pending().keys().copied().collect::<Vec<_>>(), [2, 4]);
}

#[test]
fn pending_checks_go_when_the_user_connects() {
    let t = tables(vec![group(1, "default32", 2, 10)], &[("0.0.0.0/0", 1)]);
    let cfg = config();
    let mut l = Limits::default();
    assert_eq!(
        l.on_check(
            &check(1, "Alice", "alice", "10.0.0.1"),
            &net(&[]),
            &t,
            &cfg,
            at(0)
        ),
        CheckAnswer::Allow
    );
    // alice is now connected: she counts once, not twice.
    let n = net(&[(1, "alice", "Alice", "10.0.0.1")]);
    assert!(connect(&mut l, &n, &t, 1, 0).is_empty());
    assert!(l.pending().is_empty());
    assert_eq!(
        l.on_check(&check(2, "b", "b", "10.0.0.1"), &n, &t, &cfg, at(0)),
        CheckAnswer::Allow
    );
    assert_eq!(l.pending().keys().copied().collect::<Vec<_>>(), [2]);
    // A user at the address with another ident is someone else.
    let mut l = Limits::default();
    l.on_check(
        &check(1, "alice", "alice", "10.0.0.1"),
        &net(&[]),
        &t,
        &cfg,
        at(0),
    );
    let n = net(&[(1, "alice", "carol", "10.0.0.1")]);
    connect(&mut l, &n, &t, 1, 0);
    assert_eq!(l.pending().keys().copied().collect::<Vec<_>>(), [1]);
    assert_eq!(
        l.on_check(&check(2, "b", "b", "10.0.0.1"), &n, &t, &cfg, at(0)),
        deny_clones("10.0.0.1")
    );
}

#[test]
fn a_connecting_user_removes_only_the_oldest_matching_pending_check() {
    let t = tables(vec![group(1, "default32", 10, 10)], &[("0.0.0.0/0", 1)]);
    let cfg = config();
    let mut l = Limits::default();
    l.on_check(
        &check(5, "a", "bob", "10.0.0.1"),
        &net(&[]),
        &t,
        &cfg,
        at(0),
    );
    l.on_check(
        &check(3, "b", "bob", "10.0.0.1"),
        &net(&[]),
        &t,
        &cfg,
        at(1),
    );
    l.on_check(
        &check(4, "c", "bob", "10.0.0.2"),
        &net(&[]),
        &t,
        &cfg,
        at(2),
    );
    // Registered under another nick, ident in another case: the oldest check of its address and ident goes.
    let n = net(&[(1, "carol", "BOB", "10.0.0.1")]);
    connect(&mut l, &n, &t, 1, 3);
    assert_eq!(l.pending().keys().copied().collect::<Vec<_>>(), [3, 4]);
}

#[test]
fn a_connected_user_does_not_erase_pending_checks_with_its_ident() {
    let t = tables(vec![group(1, "default32", 3, 10)], &[("0.0.0.0/0", 1)]);
    let n = net(&[(1, "a", "i", "10.0.0.1")]);
    let cfg = config();
    let mut l = Limits::default();
    assert_eq!(
        l.on_check(&check(1, "b", "i", "10.0.0.1"), &n, &t, &cfg, at(0)),
        CheckAnswer::Allow
    );
    assert_eq!(
        l.on_check(&check(2, "c", "i", "10.0.0.1"), &n, &t, &cfg, at(0)),
        CheckAnswer::Allow
    );
    assert_eq!(
        l.on_check(&check(3, "d", "i", "10.0.0.1"), &n, &t, &cfg, at(0)),
        deny_clones("10.0.0.1")
    );
}

#[test]
fn a_connecting_user_is_not_counted_twice() {
    let t = tables(vec![group(1, "default32", 2, 10)], &[("0.0.0.0/0", 1)]);
    let mut l = Limits::default();
    // The check was allowed under the nick "guest"; the user connects as "bob".
    l.on_check(
        &check(1, "guest", "bob", "10.0.0.1"),
        &net(&[(1, "a", "a", "10.0.0.1")]),
        &t,
        &config(),
        at(0),
    );
    let n = net(&[(1, "a", "a", "10.0.0.1"), (2, "bob", "bob", "10.0.0.1")]);
    assert!(connect(&mut l, &n, &t, 2, 0).is_empty());
    assert!(l.pending().is_empty());
    assert!(l.take_reports().is_empty());
}

#[test]
fn pending_checks_expire_after_30s() {
    let t = tables(vec![group(1, "default32", 1, 10)], &[("0.0.0.0/0", 1)]);
    let n = net(&[]);
    let cfg = config();
    let mut l = Limits::default();
    l.on_check(&check(1, "a", "a", "10.0.0.1"), &n, &t, &cfg, at(0));
    assert_eq!(
        l.on_check(&check(2, "b", "b", "10.0.0.1"), &n, &t, &cfg, at(29_999)),
        deny_clones("10.0.0.1")
    );
    assert_eq!(
        l.on_check(&check(2, "b", "b", "10.0.0.1"), &n, &t, &cfg, at(30_000)),
        CheckAnswer::Allow
    );
}

#[test]
fn denials_are_reported() {
    let mut g = group(1, "default32", 3, 2);
    g.gline_unidented = true;
    let t = tables(vec![g], &[("0.0.0.0/0", 1)]);
    let n = net(&[
        (1, "a", "~x", "10.0.0.1"),
        (2, "b", "~x", "10.0.0.1"),
        (3, "c", "c", "10.0.0.1"),
    ]);
    let mut l = Limits::default();
    let a = l.on_check(&check(1, "d", "~X", "10.0.0.1"), &n, &t, &config(), at(0));
    assert_eq!(a, deny_clones("10.0.0.1"));
    assert_eq!(
        l.take_reports(),
        [
            "R(i): 10.0.0.1 - *@10.0.0.1/32 (4/3) - ref: default32's 0.0.0.0/0",
            "R(u): 10.0.0.1 - ~X@10.0.0.1/32 (3/2) - ref: default32's 0.0.0.0/0",
            "R(d): 10.0.0.1 - ~*@10.0.0.1/32 (0/0) - ref: default32's 0.0.0.0/0",
        ]
    );
    assert!(l.pending().is_empty());
    assert!(l.take_reports().is_empty());
}

#[test]
fn no_gline_groups_still_refuse() {
    // As GNUWorld: `no_gline` only stops the automatic G-line; the registration check refuses all the same.
    let mut g = group(1, "noisy", 1, 1);
    g.no_gline = true;
    g.gline_unidented = true;
    let t = tables(vec![g], &[("0.0.0.0/0", 1)]);
    let n = net(&[(1, "a", "~a", "10.0.0.1")]);
    let mut l = Limits::default();
    assert_eq!(
        l.on_check(&check(1, "d", "~a", "10.0.0.1"), &n, &t, &config(), at(0)),
        deny_clones("10.0.0.1")
    );
    assert_eq!(
        l.take_reports(),
        [
            "R(i): 10.0.0.1 - *@10.0.0.1/32 (2/1) - ref: noisy's 0.0.0.0/0",
            "R(u): 10.0.0.1 - ~a@10.0.0.1/32 (2/1) - ref: noisy's 0.0.0.0/0",
            "R(d): 10.0.0.1 - ~*@10.0.0.1/32 (0/0) - ref: noisy's 0.0.0.0/0",
        ]
    );
}

/// GNUWorld's stock limit groups, as a fresh install seeds them: `default32` (5 per /32, force_count) and `default24`
/// (50 per /24) share `0.0.0.0/0`; `default64` (4 per /64) and `default48` (25 per /48) share `::/0`. Every one has an
/// ident limit of 5.
fn stock_tables() -> Snapshot {
    let mut d32 = group(1, "default32", 5, 5);
    d32.force_count = true;
    let mut d24 = group(2, "default24", 50, 5);
    d24.clone_cidr_v4 = 24;
    let mut d48 = group(3, "default48", 25, 5);
    d48.clone_cidr_v6 = 48;
    let d64 = group(4, "default64", 4, 5);
    tables(
        vec![d32, d24, d48, d64],
        &[("0.0.0.0/0", 1), ("0.0.0.0/0", 2), ("::/0", 3), ("::/0", 4)],
    )
}

#[test]
fn shared_netblocks_hold_a_client_to_every_group() {
    let t = stock_tables();
    let names = |ip: &str| -> Vec<&str> {
        let mut v: Vec<&str> = matching(ip.parse().unwrap(), &t)
            .iter()
            .map(|m| m.group.name.as_str())
            .collect();
        v.sort_unstable();
        v
    };
    assert_eq!(names("10.0.0.1"), ["default24", "default32"]);
    assert_eq!(names("2001:db8::1"), ["default48", "default64"]);
}

#[test]
fn stock_groups_refuse_per_32_and_per_24() {
    let t = stock_tables();
    // Five on one address: the sixth is refused by default32.
    let five: Vec<(u128, String)> = (1..=5).map(|i| (i, format!("n{i}"))).collect();
    let users: Vec<(u128, &str, &str, &str)> = five
        .iter()
        .map(|(i, n)| (*i, n.as_str(), n.as_str(), "10.0.0.1"))
        .collect();
    assert_eq!(
        answer(&t, &net(&users), &check(1, "x", "x", "10.0.0.1")),
        deny_clones("10.0.0.1")
    );
    // Fifty spread over a /24: the 51st is refused by default24, from an address of its own.
    let fifty: Vec<(u128, String, String)> = (1..=50)
        .map(|i| (i, format!("n{i}"), format!("10.0.1.{i}")))
        .collect();
    let users: Vec<(u128, &str, &str, &str)> = fifty
        .iter()
        .map(|(i, n, ip)| (*i, n.as_str(), n.as_str(), ip.as_str()))
        .collect();
    let mut l = Limits::default();
    assert_eq!(
        l.on_check(
            &check(1, "x", "x", "10.0.1.200"),
            &net(&users),
            &t,
            &config(),
            at(0)
        ),
        deny_clones("10.0.1.200")
    );
    assert_eq!(
        l.take_reports(),
        ["R(i): 10.0.1.200 - *@10.0.1.0/24 (51/50) - ref: default24's 0.0.0.0/0"]
    );
    // IPv6: four per /64 (default64), 25 per /48 (default48).
    let four: Vec<(u128, String, String)> = (1..=4)
        .map(|i| (i, format!("n{i}"), format!("2001:db8::{i}")))
        .collect();
    let users: Vec<(u128, &str, &str, &str)> = four
        .iter()
        .map(|(i, n, ip)| (*i, n.as_str(), n.as_str(), ip.as_str()))
        .collect();
    assert_eq!(
        answer(&t, &net(&users), &check(1, "x", "x", "2001:db8::99")),
        deny_clones("2001:db8::99")
    );
    let many: Vec<(u128, String, String)> = (1..=25)
        .map(|i| (i, format!("n{i}"), format!("2001:db8:0:{i:x}::1")))
        .collect();
    let users: Vec<(u128, &str, &str, &str)> = many
        .iter()
        .map(|(i, n, ip)| (*i, n.as_str(), n.as_str(), ip.as_str()))
        .collect();
    assert_eq!(
        answer(&t, &net(&users), &check(1, "x", "x", "2001:db8:0:ff::1")),
        deny_clones("2001:db8:0:ff::1")
    );
}

#[test]
fn a_force_count_block_is_dropped_where_a_shared_block_counts_alike() {
    // A force_count group counting per /32 next to a plain one also counting per /32 on the same block: the plain one
    // counts, the force_count one is left out, as GNUWorld does.
    let mut forced = group(1, "forced", 5, 5);
    forced.force_count = true;
    let plain = group(2, "plain", 3, 3);
    let t = tables(vec![forced, plain], &[("0.0.0.0/0", 1), ("0.0.0.0/0", 2)]);
    let got: Vec<&str> = matching("10.0.0.1".parse().unwrap(), &t)
        .iter()
        .map(|m| m.group.name.as_str())
        .collect();
    assert_eq!(got, ["plain"]);
}

#[test]
fn unspecified_addresses_are_allowed() {
    let t = tables(vec![group(1, "default32", 1, 1)], &[("0.0.0.0/0", 1)]);
    let n = net(&[(1, "a", "a", "0.0.0.0")]);
    assert_eq!(
        answer(&t, &n, &check(1, "d", "a", "0.0.0.0")),
        CheckAnswer::Allow
    );
}

/// Loopback is the default address of RustWorld's pseudo-users and clones, on every RustWorld member: a check from it
/// is allowed, and users connected from it are never G-lined, however many share it.
#[test]
fn loopback_addresses_are_never_held_to_the_limits() {
    let t = tables(
        vec![group(1, "default32", 1, 1)],
        &[("0.0.0.0/0", 1), ("::/0", 1)],
    );
    for ip in [
        "127.0.0.1",
        "127.3.2.1",
        "::1",
        "::ffff:127.0.0.1",
        "::ffff:0.0.0.0",
    ] {
        let n = net(&[(1, "a", "a", ip), (2, "b", "b", ip), (3, "c", "c", ip)]);
        assert_eq!(
            answer(&t, &n, &check(1, "d", "a", ip)),
            CheckAnswer::Allow,
            "{ip}"
        );
        let mut l = Limits::default();
        assert!(connect(&mut l, &n, &t, 3, 0).is_empty(), "{ip}");
    } // The same users at a client address are G-lined.
    let n = net(&[
        (1, "a", "a", "10.1.2.3"),
        (2, "b", "b", "10.1.2.3"),
        (3, "c", "c", "10.1.2.3"),
    ]);
    assert!(!connect(&mut Limits::default(), &n, &t, 3, 0).is_empty());
}

/// The post-connect fallback for `session` at wall clock [`NOW`] and monotonic `at(ms)`.
fn connect(l: &mut Limits, n: &NetQuery, t: &Snapshot, session: u128, ms: u64) -> Vec<AutoGline> {
    l.on_connect(
        SessionId(session),
        n,
        t,
        &Settings::default(),
        &config(),
        Clock {
            wall_ms: NOW,
            now: at(ms),
        },
    )
}

/// A reason too long for the network with its tracking id is cut to fit, keeping the id whole, as every G-line the
/// module sets.
#[test]
fn a_long_auto_gline_reason_is_cut_to_keep_the_tracking_id() {
    let t = tables(vec![group(1, "default32", 1, 10)], &[("0.0.0.0/0", 1)]);
    let n = net(&[(1, "a", "a", "10.0.0.1"), (2, "b", "b", "10.0.0.1")]);
    let mut long = config();
    long.url_excessive_conn = format!(" https://example.net/{}", "x".repeat(300));
    let g = Limits::default().on_connect(
        SessionId(2),
        &n,
        &t,
        &Settings::default(),
        &long,
        Clock {
            wall_ms: NOW,
            now: at(0),
        },
    );
    assert_eq!(g.len(), 1);
    let reason = &g[0].reason;
    assert_eq!(reason.chars().count(), crate::gline::MAX_REASON_LEN);
    assert!(
        reason.starts_with("AUTO [2] Automatically banned"),
        "{reason}"
    );
    assert!(
        reason.ends_with(&format!("x - ID: {}", g[0].tracking_id)),
        "{reason}"
    );
}

#[test]
fn auto_gline_over_the_clone_limit_once_per_30s() {
    let t = tables(vec![group(1, "default32", 3, 10)], &[("0.0.0.0/0", 1)]);
    let n = net(&[
        (1, "a", "a", "10.0.0.1"),
        (2, "b", "b", "10.0.0.1"),
        (3, "c", "c", "10.0.0.1"),
        (4, "d", "d", "10.0.0.1"),
    ]);
    let mut l = Limits::default();
    // Within the limit: nothing.
    assert!(connect(&mut l, &net(&[(1, "a", "a", "10.0.0.1")]), &t, 1, 0).is_empty());
    let g = connect(&mut l, &n, &t, 4, 0);
    assert_eq!(g.len(), 1);
    let id = g[0].tracking_id.clone();
    assert!(id.starts_with(&format!("U{}-", NOW / 1000)), "{id}");
    assert_eq!(
        g,
        [AutoGline {
            mask: "*@10.0.0.1/32".to_owned(),
            reason: format!(
                "AUTO [4] Automatically banned for excessive connections{URL} - ID: {id}"
            ),
            set_ms: NOW,
            expire_ms: NOW + 3_600_000,
            tracking_id: id.clone(),
            log:
                "Glining *@10.0.0.1/32 for excessive connections (4/3) [ref: default32's 0.0.0.0/0]"
                    .to_owned(),
        }]
    );
    assert_eq!(
        g[0].action(),
        Action::Gline {
            source: Source::Server,
            mask: "*@10.0.0.1/32".to_owned(),
            reason: g[0].reason.clone(),
            expire_ms: NOW + 3_600_000,
            lifetime_ms: None,
            active: Some(true),
        }
    );
    // The row stored for it: set by the pseudo-user, with the tracking id the reason carries.
    let ms = i64::try_from(NOW).unwrap();
    assert_eq!(
        g[0].row("uworld"),
        NewGline {
            mask: "*@10.0.0.1/32".to_owned(),
            reason: g[0].reason.clone(),
            set_by: "uworld".to_owned(),
            set_at: ms,
            expires_at: Some(ms + 3_600_000),
            tracking_id: id,
            updated_at: ms,
        }
    );
    assert!(connect(&mut l, &n, &t, 4, 29_999).is_empty());
    assert_eq!(connect(&mut l, &n, &t, 4, 30_000).len(), 1);
}

/// `reason` without its ` - ID: <tracking id>` suffix.
fn without_id(reason: &str) -> String {
    let (text, id) = reason.rsplit_once(" - ID: U").unwrap();
    assert!(!id.is_empty(), "{reason}");
    text.to_owned()
}

#[test]
fn every_auto_gline_carries_its_own_tracking_id() {
    let mut g = group(1, "corp", 2, 10);
    g.is_group = true;
    let t = tables(vec![g], &[("10.0.0.0/24", 1), ("192.168.0.0/24", 1)]);
    let n = net(&[
        (1, "a", "a", "10.0.0.1"),
        (2, "b", "b", "192.168.0.1"),
        (3, "c", "c", "192.168.0.2"),
    ]);
    let got = connect(&mut Limits::default(), &n, &t, 3, 0);
    assert_eq!(got.len(), 2);
    assert_ne!(got[0].tracking_id, got[1].tracking_id);
    for g in &got {
        assert!(
            g.reason.ends_with(&format!(" - ID: {}", g.tracking_id)),
            "{g:?}"
        );
        assert_eq!(g.reason.matches(" - ID: ").count(), 1, "{g:?}");
    }
}

#[test]
fn auto_gline_masks_per_kind() {
    let t = tables(vec![group(1, "default32", 10, 1)], &[("0.0.0.0/0", 1)]);
    let n = net(&[(1, "a", "~bob", "10.0.0.1"), (2, "b", "~Bob", "10.0.0.1")]);
    let masks: Vec<(String, String)> = connect(&mut Limits::default(), &n, &t, 2, 0)
        .into_iter()
        .map(|g| (g.mask, without_id(&g.reason)))
        .collect();
    assert_eq!(
        masks,
        [(
            "~Bob@10.0.0.1/32".to_owned(),
            format!("AUTO [2] Automatically banned for excessive IDENT connections (~Bob@){URL}")
        )]
    );
}

#[test]
fn unidented_clients_are_reported_not_glined() {
    let mut g = group(1, "strict", 10, 10);
    g.gline_unidented = true;
    let t = tables(vec![g], &[("10.0.0.0/8", 1)]);
    let n = net(&[(1, "a", "~bob", "10.0.0.1")]);
    let mut l = Limits::default();
    assert!(connect(&mut l, &n, &t, 1, 0).is_empty());
    assert_eq!(
        l.take_excess_reports(),
        ["Unidented client ~bob@10.0.0.1 [ref: strict's 10.0.0.0/8] (will _NOT_ GLINE)"]
    );
    // Throttled like the other reports.
    assert!(connect(&mut l, &n, &t, 1, 1_000).is_empty());
    assert!(l.take_excess_reports().is_empty());
}

#[test]
fn no_gline_groups_do_not_report_unidented_clients() {
    // As GNUWorld: a no_gline group reports its other excesses, but not its unidented clients.
    let mut quiet = group(1, "quiet", 1, 10);
    quiet.gline_unidented = true;
    quiet.no_gline = true;
    let t = tables(vec![quiet], &[("10.0.0.0/8", 1)]);
    let n = net(&[(1, "a", "~bob", "10.0.0.1"), (2, "b", "~bob", "10.0.0.1")]);
    let mut l = Limits::default();
    assert!(connect(&mut l, &n, &t, 2, 0).is_empty());
    assert_eq!(
        l.take_excess_reports(),
        [
            "Excessive connections (2/1) from subnet *@10.0.0.1/32 [ref: quiet's 10.0.0.0/8] (will _NOT_ GLINE)"
        ]
    );
}

#[test]
fn only_new_connections_are_glined() {
    let t = tables(vec![group(1, "default32", 1, 10)], &[("0.0.0.0/0", 1)]);
    let users = [(1, "a", "a", "10.0.0.1"), (2, "b", "b", "10.0.0.1")];
    let report = "Excessive connections (2/1) from subnet *@10.0.0.1/32 [ref: default32's 0.0.0.0/0] \
                      (will _NOT_ GLINE: not a new connection)";
    // Back after a split heal: connected an hour ago.
    let mut l = Limits::default();
    assert!(connect(&mut l, &net_at(&users, NOW - 3_600_000), &t, 2, 0).is_empty());
    assert_eq!(l.take_excess_reports(), [report]);
    // An unknown connect time is not new either.
    let mut l = Limits::default();
    assert!(connect(&mut l, &net_at(&users, 0), &t, 2, 0).is_empty());
    assert_eq!(l.take_excess_reports(), [report]);
    // Connected within the last minute, give or take the clock skew allowed: the user's server may run a few
    // seconds behind this member's clock (the user looks older) or ahead of it (it connected "in the future").
    for (connected, glined) in [
        (NOW - 59_999, true),
        (NOW - NEW_CONNECTION_MS - CLOCK_SKEW_MS + 1, true),
        (NOW - NEW_CONNECTION_MS - CLOCK_SKEW_MS, false),
        (NOW + CLOCK_SKEW_MS, true),
        // Far ahead: a clock that wrong says nothing about when the user connected.
        (NOW + CLOCK_SKEW_MS + 1, false),
    ] {
        let mut l = Limits::default();
        let got = connect(&mut l, &net_at(&users, connected), &t, 2, 0);
        assert_eq!(got.len(), usize::from(glined), "connected at {connected}");
        if !glined {
            assert_eq!(
                l.take_excess_reports(),
                [report],
                "connected at {connected}"
            );
        }
    }
}

#[test]
fn auto_gline_of_an_is_group_covers_every_netblock() {
    let mut g = group(1, "corp", 2, 10);
    g.is_group = true;
    let t = tables(vec![g], &[("10.0.0.0/24", 1), ("192.168.0.0/24", 1)]);
    let n = net(&[
        (1, "a", "a", "10.0.0.1"),
        (2, "b", "b", "192.168.0.1"),
        (3, "c", "c", "192.168.0.2"),
    ]);
    let got: Vec<(String, String)> = connect(&mut Limits::default(), &n, &t, 3, 0)
        .into_iter()
        .map(|g| (g.mask, without_id(&g.reason)))
        .collect();
    let reason = format!("AUTO [3] [corp] Automatically banned for excessive connections{URL}");
    assert_eq!(
        got,
        [
            ("*@10.0.0.0/24".to_owned(), reason.clone()),
            ("*@192.168.0.0/24".to_owned(), reason),
        ]
    );
}

#[test]
fn auto_gline_refuses_too_wide_blocks() {
    let mut g = group(1, "wide", 1, 10);
    g.clone_cidr_v4 = 8;
    let t = tables(vec![g], &[("0.0.0.0/0", 1)]);
    let n = net(&[(1, "a", "a", "10.0.0.1"), (2, "b", "b", "10.9.0.1")]);
    let mut l = Limits::default();
    assert!(connect(&mut l, &n, &t, 2, 0).is_empty());
    assert_eq!(
        l.take_excess_reports(),
        [
            "Not glining *@10.0.0.0/8 for excessive connections (2/1) [ref: wide's 0.0.0.0/0]: wider than /16"
        ]
    );
}

#[test]
fn auto_gline_refuses_ipv6_blocks_covering_all_of_ipv4() {
    // `::a.b.c.d` (IPv4-compatible) users counted per /32: `::/32` holds every IPv4 address.
    let mut g = group(1, "wide6", 1, 10);
    g.clone_cidr_v6 = 32;
    let t = tables(vec![g], &[("::/0", 1)]);
    let n = net(&[(1, "a", "a", "::10.0.0.1"), (2, "b", "b", "::10.9.0.1")]);
    let mut l = Limits::default();
    assert!(connect(&mut l, &n, &t, 2, 0).is_empty());
    assert_eq!(
        l.take_excess_reports(),
        ["Not glining *@::/32 for excessive connections (2/1) [ref: wide6's ::/0]: wider than /16"]
    );
}

#[test]
fn no_gline_groups_report_throttled() {
    let mut g = group(1, "noisy", 1, 10);
    g.no_gline = true;
    let t = tables(vec![g], &[("0.0.0.0/0", 1)]);
    let n = net(&[(1, "a", "a", "10.0.0.1"), (2, "b", "b", "10.0.0.1")]);
    let line = "Excessive connections (2/1) from subnet *@10.0.0.1/32 [ref: noisy's 0.0.0.0/0] (will _NOT_ GLINE)";
    let mut l = Limits::default();
    assert!(connect(&mut l, &n, &t, 2, 0).is_empty());
    assert_eq!(l.take_excess_reports(), [line]);
    assert!(connect(&mut l, &n, &t, 2, 1_000).is_empty());
    assert!(l.take_excess_reports().is_empty());
    // After the interval (5m) it is reported again.
    connect(&mut l, &n, &t, 2, 300_000);
    assert_eq!(l.take_excess_reports(), [line]);
    // Or once it grew by 100.
    let users: Vec<(u128, String)> = (1..=102).map(|i| (i, format!("n{i}"))).collect();
    let many: Vec<(u128, &str, &str, &str)> = users
        .iter()
        .map(|(i, nick)| (*i, nick.as_str(), nick.as_str(), "10.0.0.1"))
        .collect();
    connect(&mut l, &net(&many), &t, 1, 301_000);
    assert_eq!(
        l.take_excess_reports(),
        [
            "Excessive connections (102/1) from subnet *@10.0.0.1/32 [ref: noisy's 0.0.0.0/0] (will _NOT_ GLINE)"
        ]
    );
}

fn answering(users: &[(u128, &str, &str, &str)]) -> (Ctx, rustworld_core::ctx::HostLog) {
    Ctx::new_for_test_answering(
        "ccontrol",
        BTreeSet::from([Scope::QueryAnswer, Scope::Gline]),
        None,
        Arc::new(state(users)),
        |_| Outcome::Confirmed,
    )
}

#[tokio::test]
async fn checks_are_answered_through_the_host() {
    let t = tables(vec![group(1, "default32", 1, 10)], &[("0.0.0.0/0", 1)]);
    let (ctx, log) = answering(&[(1, "a", "a", "10.0.0.1")]);
    let mut l = Limits::default();
    l.handle_check(
        &ctx,
        QueryId(7),
        &check(1, "d", "d", "10.0.0.1"),
        Some(&t),
        &config(),
        at(0),
    );
    l.handle_check(
        &ctx,
        QueryId(8),
        &check(2, "e", "e", "10.0.0.2"),
        Some(&t),
        &config(),
        at(0),
    );
    let (actions, _) = log.take().await;
    assert_eq!(
        actions,
        [
            Action::CheckReply {
                query: QueryId(7),
                reply: format!("NO Connection limit exceeded from 10.0.0.1{URL}"),
            },
            Action::CheckReply {
                query: QueryId(8),
                reply: "OK".to_owned(),
            },
        ]
    );
}

#[test]
fn unloaded_tables_are_noted_once() {
    let mut l = Limits::default();
    assert!(l.note_no_tables().is_some());
    assert!(l.note_no_tables().is_none());
    let t = tables(vec![], &[]);
    l.on_check(
        &check(1, "a", "a", "10.0.0.1"),
        &net(&[]),
        &t,
        &config(),
        at(0),
    );
    assert!(l.note_no_tables().is_some());
}

#[tokio::test]
async fn unloaded_tables_allow_checks() {
    let (ctx, log) = answering(&[(1, "a", "a", "10.0.0.1")]);
    let mut l = Limits::default();
    l.handle_check(
        &ctx,
        QueryId(7),
        &check(1, "d", "d", "10.0.0.1"),
        None,
        &config(),
        at(0),
    );
    let (actions, _) = log.take().await;
    assert_eq!(
        actions,
        [Action::CheckReply {
            query: QueryId(7),
            reply: "OK".to_owned(),
        }]
    );
}

#[tokio::test]
async fn connects_submit_the_auto_gline() {
    let t = tables(vec![group(1, "default32", 1, 10)], &[("0.0.0.0/0", 1)]);
    let (ctx, log) = answering(&[(1, "a", "a", "10.0.0.1"), (2, "b", "b", "10.0.0.1")]);
    let mut l = Limits::default();
    l.handle_connect(
        &ctx,
        SessionId(2),
        &t,
        &Settings::default(),
        &config(),
        Clock {
            wall_ms: NOW,
            now: at(0),
        },
    );
    let (actions, _) = log.take().await;
    assert_eq!(actions.len(), 1);
    let Action::Gline {
        mask,
        source: Source::Server,
        reason,
        ..
    } = &actions[0]
    else {
        panic!("{actions:?}");
    };
    assert_eq!(mask, "*@10.0.0.1/32");
    // The row for the module task to store: the same reason, tracking id included, set by the pseudo-user.
    let rows = l.take_auto_glines();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(&rows[0].mask, mask);
    assert_eq!(&rows[0].reason, reason);
    assert_eq!(rows[0].set_by, "uworld");
    assert!(
        reason.ends_with(&format!(" - ID: {}", rows[0].tracking_id)),
        "{reason}"
    );
    assert!(l.take_auto_glines().is_empty());
}

#[tokio::test]
async fn an_auto_gline_not_sent_is_not_stored() {
    let t = tables(vec![group(1, "default32", 1, 10)], &[("0.0.0.0/0", 1)]);
    // No `gline` scope: the submit fails.
    let (ctx, _log) = Ctx::new_for_test_answering(
        "ccontrol",
        BTreeSet::from([Scope::QueryAnswer]),
        None,
        Arc::new(state(&[
            (1, "a", "a", "10.0.0.1"),
            (2, "b", "b", "10.0.0.1"),
        ])),
        |_| Outcome::Confirmed,
    );
    let mut l = Limits::default();
    l.handle_connect(
        &ctx,
        SessionId(2),
        &t,
        &Settings::default(),
        &config(),
        Clock {
            wall_ms: NOW,
            now: at(0),
        },
    );
    assert!(l.take_auto_glines().is_empty());
}

/// The limit groups (name, IPv4 and IPv6 counting prefixes, connection and ident limits, force_count), by name.
async fn seeded_groups(pool: &sqlx::PgPool) -> Vec<(String, i16, i16, i32, i32, bool)> {
    sqlx::query_as(
        "SELECT name, clone_cidr_v4, clone_cidr_v6, max_clones, max_ident, force_count \
         FROM ccontrol.limit_groups ORDER BY name",
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

/// A fresh test database (and a pool on it) migrated by the first migration only, as an install from before the
/// second one is.
async fn first_migration_only(url: &str) -> (crate::tests::TestDb, sqlx::PgPool) {
    let db = crate::tests::create_test_database(url).await;
    let pool = sqlx::PgPool::connect(&db.url).await.unwrap();
    let first: &'static sqlx::migrate::Migrator = Box::leak(Box::new(sqlx::migrate::Migrator {
        migrations: std::borrow::Cow::Owned(vec![crate::MIGRATOR.migrations[0].clone()]),
        ..sqlx::migrate::Migrator::DEFAULT
    }));
    rustworld_db::migrate::run_embedded(&pool, first, crate::SCHEMA)
        .await
        .unwrap();
    (db, pool)
}

/// Applies every migration to `pool`.
async fn migrate_all(pool: &sqlx::PgPool) {
    rustworld_db::migrate::run_embedded(pool, &crate::MIGRATOR, crate::SCHEMA)
        .await
        .unwrap();
}

/// GNUWorld's stock limit groups replace the first migration's seeds only on a fresh install: an install with opers,
/// or whose seeded groups were changed, keeps its groups. A netblock may be shared by groups, but held by a group
/// once (needs `RUSTWORLD_TEST_PG`).
#[tokio::test]
async fn the_stock_limits_are_seeded_on_fresh_installs_only() {
    let Ok(url) = std::env::var("RUSTWORLD_TEST_PG") else {
        eprintln!(
            "skipping the_stock_limits_are_seeded_on_fresh_installs_only: RUSTWORLD_TEST_PG is not set"
        );
        return;
    };
    let old_seeds = vec![
        ("default32".to_owned(), 32, 64, 5, 3, false),
        ("default64".to_owned(), 32, 64, 5, 3, false),
    ];
    // An install in use (it has opers) keeps the old seeds.
    let (_db, pool) = first_migration_only(&url).await;
    sqlx::query("INSERT INTO ccontrol.opers (account, level) VALUES ('root', 5)")
        .execute(&pool)
        .await
        .unwrap();
    migrate_all(&pool).await;
    assert_eq!(seeded_groups(&pool).await, old_seeds);
    pool.close().await;

    // So does one whose seeded groups were changed.
    let (_db, pool) = first_migration_only(&url).await;
    sqlx::query("UPDATE ccontrol.limit_groups SET max_clones = 6 WHERE name = 'default64'")
        .execute(&pool)
        .await
        .unwrap();
    migrate_all(&pool).await;
    let mut changed = old_seeds.clone();
    changed[1].3 = 6;
    assert_eq!(seeded_groups(&pool).await, changed);
    // A block may now be held by two groups, but by one group only once.
    let share = "INSERT INTO ccontrol.limit_netblocks (cidr, group_id) \
                 SELECT '0.0.0.0/0', id FROM ccontrol.limit_groups WHERE name = 'default64'";
    sqlx::query(share).execute(&pool).await.unwrap();
    let dup = sqlx::query(share).execute(&pool).await.unwrap_err();
    let code = dup
        .as_database_error()
        .and_then(|e| e.code())
        .map(|c| c.into_owned());
    assert_eq!(code.as_deref(), Some("23505"), "{dup}");
    pool.close().await;

    // An untouched first install without opers is fresh: it gets the stock groups, each block shared by two.
    let (_db, pool) = first_migration_only(&url).await;
    migrate_all(&pool).await;
    assert_eq!(
        seeded_groups(&pool).await,
        [
            ("default24".to_owned(), 24, 64, 50, 5, false),
            ("default32".to_owned(), 32, 64, 5, 5, true),
            ("default48".to_owned(), 32, 48, 25, 5, false),
            ("default64".to_owned(), 32, 64, 4, 5, false),
        ]
    );
    let blocks: Vec<(String, i64)> = sqlx::query_as(
        "SELECT cidr::text AS block, count(*) FROM ccontrol.limit_netblocks GROUP BY cidr ORDER BY cidr",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        blocks,
        [("0.0.0.0/0".to_owned(), 2), ("::/0".to_owned(), 2)]
    );
    pool.close().await;
}

/// An automatic G-line is stored with its tracking id by the module task as soon as it handles the connect, without
/// waiting for a `Resync`; the network's copy of it (set by this member) is then not stored again (needs
/// `RUSTWORLD_TEST_PG`).
#[tokio::test]
async fn the_auto_gline_is_stored_with_its_tracking_id_at_once() {
    use crate::commands::tests::Fixture;
    use crate::store::NewLimitGroup;
    let Some(f) = Fixture::new("the_auto_gline_is_stored_with_its_tracking_id_at_once").await
    else {
        return;
    };
    let mut users = state(&[(1, "a", "a", "10.9.0.1"), (2, "b", "b", "10.9.0.1")]);
    for u in users.users.values_mut() {
        u.connected_ms = rustworld_util::time::now_unix_ms();
    }
    let mut f = f.with_net(users);
    let tight = f
        .store_mut()
        .add_limit_group(&NewLimitGroup::new("tight", 1, 1))
        .await
        .unwrap();
    f.store_mut()
        .add_netblock(&Netblock {
            cidr: Cidr::parse("10.9.0.0/16").unwrap(),
            group_id: tight.id,
            added_by: None,
            added_at: None,
        })
        .await
        .unwrap();
    f.deliver(rustworld_core::NetEvent::UserConnected {
        session: SessionId(2),
        nick: "b".to_owned(),
    })
    .await;
    f.replies(0).await;
    let (actions, _) = f.sent();
    let reason = actions
        .iter()
        .find_map(|a| match a {
            Action::Gline { mask, reason, .. } if mask == "*@10.9.0.1/32" => Some(reason.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("{actions:?}"));
    let row = f.store().gline("*@10.9.0.1/32").await.unwrap().unwrap();
    assert_eq!(row.reason, reason);
    assert_eq!(row.set_by, "uworld");
    assert!(row.tracking_id.starts_with('U'), "{row:?}");
    assert!(
        reason.ends_with(&format!(" - ID: {}", row.tracking_id)),
        "{reason}"
    );
    // Recorded in the audit log, as GNUWorld writes it to its command log.
    let (audit, _) = f.take_logs();
    assert!(
        audit.iter().any(
            |r| r.get("command").map(String::as_str) == Some("AUTOGLINE")
                && r.get("args").is_some_and(
                    |a| a.starts_with("Glining *@10.9.0.1/32 for excessive connections (2/1)")
                )
        ),
        "{audit:?}"
    );
    // The network shows the G-line, set by this member: the table keeps the one row it has.
    let info = rustworld_core::GlineInfo {
        mask: "*@10.9.0.1/32".to_owned(),
        reason: reason.clone(),
        set_by: f.ctx().member_name().to_owned(),
        expire_ms: u64::try_from(row.expires_at.unwrap()).unwrap(),
        lifetime_ms: u64::MAX,
        active: true,
    };
    f.deliver(rustworld_core::NetEvent::GlineAdded {
        mask: info.mask.clone(),
        info,
    })
    .await;
    let rows = f.store().glines().await.unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].tracking_id, row.tracking_id);
}

/// A `Resync` that comes after an automatic G-line was stored but before the network shows it keeps its row: the
/// reconciliation counts the G-line as being set (needs `RUSTWORLD_TEST_PG`).
#[tokio::test]
async fn a_resync_keeps_an_auto_gline_the_network_does_not_show_yet() {
    use crate::commands::tests::Fixture;
    use crate::store::NewLimitGroup;
    let Some(f) = Fixture::new("a_resync_keeps_an_auto_gline_the_network_does_not_show_yet").await
    else {
        return;
    };
    let mut users = state(&[(1, "a", "a", "10.9.0.1"), (2, "b", "b", "10.9.0.1")]);
    for u in users.users.values_mut() {
        u.connected_ms = rustworld_util::time::now_unix_ms();
    }
    let mut f = f.with_net(users);
    let tight = f
        .store_mut()
        .add_limit_group(&NewLimitGroup::new("tight", 1, 1))
        .await
        .unwrap();
    f.store_mut()
        .add_netblock(&Netblock {
            cidr: Cidr::parse("10.9.0.0/16").unwrap(),
            group_id: tight.id,
            added_by: None,
            added_at: None,
        })
        .await
        .unwrap();
    f.deliver(rustworld_core::NetEvent::UserConnected {
        session: SessionId(2),
        nick: "b".to_owned(),
    })
    .await;
    assert!(f.store().gline("*@10.9.0.1/32").await.unwrap().is_some());
    f.deliver(rustworld_core::NetEvent::Resync).await;
    assert!(
        f.store().gline("*@10.9.0.1/32").await.unwrap().is_some(),
        "the Resync deleted the row of an auto G-line being set"
    );
}

/// The users of this member's own server (its pseudo-users and mod.cloner's clones) share the member's address and
/// are never held to the limits: two of them over a limit of one G-line nothing (needs `RUSTWORLD_TEST_PG`).
#[tokio::test]
async fn this_members_own_users_are_not_glined() {
    use ircu3_core::netconfig::{NetConfig, NetMember, NetRole};
    use rustworld_mesh::ServerId;
    use rustworld_mesh::testkit::DEFAULT_OWNER;

    use crate::commands::tests::Fixture;
    use crate::store::NewLimitGroup;
    let Some(f) = Fixture::new("this_members_own_users_are_not_glined").await else {
        return;
    };
    // The test host's member is `test.member`; the users the state builder makes are owned by its server.
    let own = DEFAULT_OWNER.server;
    let member = |id: ServerId, name: &str, role: NetRole| NetMember {
        id,
        name: name.into(),
        role,
        votes: u16::from(role != NetRole::Service),
        address: None,
        cert_sha256: vec!["0".repeat(64)],
        key_sha256: Vec::new(),
        client_address: None,
    };
    let mut users = state(&[(1, "a", "a", "127.0.0.1"), (2, "b", "b", "127.0.0.1")]);
    for u in users.users.values_mut() {
        u.connected_ms = rustworld_util::time::now_unix_ms();
    }
    users.network = Some(NetConfig {
        version: 1,
        name: "testnet".into(),
        admin_key: [0; 32],
        members: vec![
            member(ServerId(2), "hub.example.net", NetRole::Hub),
            member(own, "test.member", NetRole::Service),
        ],
        links: vec![],
        features: Default::default(),
        limits: Default::default(),
        quorum: Default::default(),
        settings: Default::default(),
        nick_jupes: Vec::new(),
        oper_classes: ircu3_core::oper::default_oper_classes(),
        p10: None,
        registration_checks: Vec::new(),
        sline: None,
        services: Vec::new(),
    });
    let mut f = f.with_net(users);
    let tight = f
        .store_mut()
        .add_limit_group(&NewLimitGroup::new("tight", 1, 1))
        .await
        .unwrap();
    f.store_mut()
        .add_netblock(&Netblock {
            cidr: Cidr::parse("127.0.0.0/8").unwrap(),
            group_id: tight.id,
            added_by: None,
            added_at: None,
        })
        .await
        .unwrap();
    f.deliver(rustworld_core::NetEvent::UserConnected {
        session: SessionId(2),
        nick: "b".to_owned(),
    })
    .await;
    f.replies(0).await;
    let (actions, _) = f.sent();
    assert!(
        !actions.iter().any(|a| matches!(a, Action::Gline { .. })),
        "{actions:?}"
    );
}
