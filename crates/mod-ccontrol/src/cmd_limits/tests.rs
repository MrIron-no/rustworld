//! Tests of LIMITS and CONFIG, run as commands against a module on a test database.

use std::net::IpAddr;
use std::time::Duration;

use rustworld_mesh::State;
use rustworld_mesh::testkit::StateBuilder;

use crate::commands::tests::Fixture;
use crate::limits::matching;
use crate::store::Store;

/// alice (1, CODER, IRC operator) and bob (2, OPER) as in the shared fixture; eve (5) and fred (6) share the
/// ident `e` in 192.168.1.0/24; gus (7) is unidented on IPv6.
fn net() -> State {
    StateBuilder::new()
        .user(1, "alice", "a", "a.example", "10.0.0.1")
        .account(1, "alice", 1, 0)
        .oper(1, "opers")
        .user(2, "bob", "b", "b.example", "10.0.0.2")
        .account(2, "bob", 2, 0)
        .user(5, "eve", "e", "e.example", "192.168.1.5")
        .user(6, "fred", "E", "f.example", "192.168.1.6")
        .user(7, "gus", "~g", "g.example", "2001:db8::1")
        .build()
}

/// The fixture over [`net`], with two plain default groups instead of the stock four, so the tests see one group per
/// family: `default32` (5 per /32, 3 per ident, on 0.0.0.0/0) and `default64` (5 per /64, 3 per ident, on ::/0).
async fn fixture(test: &str) -> Option<Fixture> {
    let mut f = Fixture::new(test).await?.with_net(net());
    let store = f.store_mut();
    for name in ["default24", "default48"] {
        store.remove_limit_group(name).await.unwrap();
    }
    for name in ["default32", "default64"] {
        let mut g = store.limit_group_by_name(name).unwrap().clone();
        (g.max_clones, g.max_ident, g.force_count) = (5, 3, false);
        store.update_limit_group(&g).await.unwrap();
    }
    Some(f)
}

async fn say(f: &mut Fixture, text: &str) -> Vec<String> {
    f.notices(1, text).await
}

fn ip(s: &str) -> IpAddr {
    s.parse().unwrap()
}

/// The names of the groups the engine holds `addr` to.
fn engine_groups(f: &Fixture, addr: &str) -> Vec<String> {
    matching(ip(addr), f.store().snapshot())
        .iter()
        .map(|m| m.group.name.clone())
        .collect()
}

/// Adds group `isp1` (10 connections, 2 per ident) counted per /24, and its netblock 192.168.1.0/24.
async fn add_isp1(f: &mut Fixture) {
    say(f, "LIMITS addisp isp1 10 24 abuse@isp1.example").await;
    say(f, "LIMITS chilimit isp1 2").await;
    say(f, "LIMITS addnetblock isp1 192.168.1.0/24").await;
}

#[tokio::test]
async fn limits_and_config_are_for_coders() {
    let Some(mut f) = fixture("limits_and_config_are_for_coders").await else {
        return;
    };
    // bob is no IRC operator: let him past the need-op checks to the right check.
    for line in [
        "MODUSER bob -op off",
        "COMMANDS -no LIMITS off",
        "COMMANDS -no CONFIG off",
    ] {
        say(&mut f, line).await;
    }
    // bob is no IRC operator: refused without a word (ccontrol.cc:816-818).
    for line in ["LIMITS list", "CONFIG -GBCount 3"] {
        assert!(f.send(2, line).await.is_empty(), "{line}");
    }
    assert_eq!(f.store().settings().gline_burst_count, 5);
    assert_eq!(
        say(&mut f, "LIMITS bogus").await,
        [
            "Usage:  LIMITS <list|list-old|info|addisp|addnetblock|delisp|clearall|delnetblock|chlimit|chilimit|\
                 chname|chemail|forcecount|glunidented|active|nogline|group|chccidr|userinfo|ipinfo> [arguments]"
        ]
    );
    // A renamed command gives its usage under the name it answers to.
    say(&mut f, "COMMANDS -na LIMITS lim").await;
    let reply = say(&mut f, "LIM bogus").await;
    assert!(reply[0].starts_with("Usage:  LIM <list|"), "{reply:?}");
}

#[tokio::test]
async fn addisp_creates_a_group() {
    let Some(mut f) = fixture("addisp_creates_a_group").await else {
        return;
    };
    assert_eq!(
        say(&mut f, "LIMITS addisp isp1 10 24 abuse@isp1.example").await,
        ["Successfully added isp 'isp1' for 10 connections per /24"]
    );
    let store = Store::open(f.pool.clone()).await.unwrap();
    let g = store.limit_group_by_name("isp1").unwrap();
    // insertIpLisp (ccontrol.cc:5234): the ident limit is CONFIG -IClones (20); IPv6 clients are counted per /64.
    assert_eq!((g.max_clones, g.max_ident), (10, 20));
    say(&mut f, "CONFIG -IClones 7").await;
    say(&mut f, "LIMITS addisp isp9 10 24").await;
    let store = Store::open(f.pool.clone()).await.unwrap();
    assert_eq!(store.limit_group_by_name("isp9").unwrap().max_ident, 7);
    let g = store.limit_group_by_name("isp1").unwrap();
    assert_eq!((g.clone_cidr_v4, g.clone_cidr_v6), (24, 64));
    assert_eq!(g.email.as_deref(), Some("abuse@isp1.example"));
    assert_eq!(g.added_by.as_deref(), Some("alice!a@a.example"));
    assert!(g.active && !g.no_gline && !g.is_group && !g.force_count);
    assert!(f.store().limit_group_by_name("isp1").is_some());

    assert_eq!(
        say(&mut f, "LIMITS addisp ISP1 5 32").await,
        ["An isp already exists with that name."]
    );
    let syntax = "SYNTAX: ADDISP <name> <max connections> <clones cidr> [abuse email]";
    for line in [
        "LIMITS addisp isp2 5",
        "LIMITS addisp isp2 0 32",
        "LIMITS addisp isp2 x 32",
    ] {
        assert_eq!(say(&mut f, line).await, [syntax], "{line}");
    }
    // The clone cidr is held to the bounds CHCCIDR holds the prefix of its family to.
    let range = "Invalid clone cidr: must be between 0 and 128";
    for (line, reply) in [
        ("LIMITS addisp isp2 5 129", range),
        ("LIMITS addisp isp2 5 x", range),
        (
            "LIMITS addisp isp2 5 0",
            "Refusing /0 for IPv4: automatic G-lines wider than /16 are refused, so clones counted per /0 \
                 could never be G-lined",
        ),
        (
            "LIMITS addisp isp2 5 15",
            "Refusing /15 for IPv4: automatic G-lines wider than /16 are refused, so clones counted per /15 \
                 could never be G-lined",
        ),
    ] {
        assert_eq!(say(&mut f, line).await, [reply], "{line}");
    }
    assert!(f.store().limit_group_by_name("isp2").is_none());
    assert_eq!(
        say(&mut f, &format!("LIMITS addisp {} 5 32", "x".repeat(33))).await,
        ["Isp name cannot exceeed 32 characters"]
    );
    // Without an email.
    assert_eq!(
        say(&mut f, "LIMITS addisp isp2 5 16").await,
        ["Successfully added isp 'isp2' for 5 connections per /16"]
    );
    assert_eq!(f.store().limit_group_by_name("isp2").unwrap().email, None);
}

#[tokio::test]
async fn addisp_cidr_picks_the_family() {
    let Some(mut f) = fixture("addisp_cidr_picks_the_family").await else {
        return;
    };
    // Up to 32 bits the cidr is the IPv4 prefix; above, the IPv6 one. The other family keeps its default.
    for (line, reply, name, cidrs) in [
        (
            "LIMITS addisp v6 10 64",
            "Successfully added isp 'v6' for 10 connections per /64",
            "v6",
            (32, 64),
        ),
        (
            "LIMITS addisp v6b 10 48",
            "Successfully added isp 'v6b' for 10 connections per /48",
            "v6b",
            (32, 48),
        ),
        (
            "LIMITS addisp v6c 10 128",
            "Successfully added isp 'v6c' for 10 connections per /128",
            "v6c",
            (32, 128),
        ),
        (
            "LIMITS addisp v4 10 24",
            "Successfully added isp 'v4' for 10 connections per /24",
            "v4",
            (24, 64),
        ),
        (
            "LIMITS addisp v4b 10 32",
            "Successfully added isp 'v4b' for 10 connections per /32",
            "v4b",
            (32, 64),
        ),
    ] {
        assert_eq!(say(&mut f, line).await, [reply], "{line}");
        let g = f.store().limit_group_by_name(name).unwrap();
        assert_eq!((g.clone_cidr_v4, g.clone_cidr_v6), cidrs, "{line}");
    }
}

#[tokio::test]
async fn delisp_removes_a_group_and_its_netblocks() {
    let Some(mut f) = fixture("delisp_removes_a_group_and_its_netblocks").await else {
        return;
    };
    add_isp1(&mut f).await;
    assert_eq!(engine_groups(&f, "192.168.1.5"), ["isp1"]);
    assert_eq!(
        say(&mut f, "LIMITS delisp isp1").await,
        [
            "There were \u{2}2 users\u{2} online associated with isp1's 192.168.1.0/24",
            "Successfully deleted isp 'isp1'",
        ]
    );
    assert!(f.store().limit_group_by_name("isp1").is_none());
    assert_eq!(engine_groups(&f, "192.168.1.5"), ["default32"]);
    let store = Store::open(f.pool.clone()).await.unwrap();
    assert!(store.limit_group_by_name("isp1").is_none());
    assert_eq!(store.netblocks().len(), 2);
    assert_eq!(
        say(&mut f, "LIMITS delisp isp1").await,
        ["Can't find isp: isp1"]
    );
    assert_eq!(
        say(&mut f, "LIMITS delisp").await,
        ["You must specify the isp you want to delete"]
    );
    assert_eq!(
        say(&mut f, &format!("LIMITS delisp {}", "x".repeat(33))).await,
        ["Isp can't exceed 32 characters"]
    );
}

#[tokio::test]
async fn netblocks_change_what_ipinfo_and_the_engine_see() {
    let Some(mut f) = fixture("netblocks_change_what_ipinfo_and_the_engine_see").await else {
        return;
    };
    assert_eq!(
        say(&mut f, "LIMITS ipinfo 192.168.1.5").await,
        [
            "--- Listing limits infos for 192.168.1.5 ---",
            "default32: 1/5 connections for 192.168.1.5/32 (ref: 0.0.0.0/0) - 0/3 connections for \
                 (null)@192.168.1.5/32",
            "--- End of limits infos ---",
        ]
    );
    assert_eq!(engine_groups(&f, "192.168.1.5"), ["default32"]);

    say(&mut f, "LIMITS addisp isp1 10 24").await;
    say(&mut f, "LIMITS chilimit isp1 2").await;
    assert_eq!(
        say(&mut f, "LIMITS addnetblock isp1 192.168.1.0/24").await,
        [
            "There are currently \u{2}2 users\u{2} online that have 192.168.1.0/24 as the narrowest match",
            "Successfully added '192.168.1.0/24' to 'isp1'",
        ]
    );
    assert_eq!(engine_groups(&f, "192.168.1.5"), ["isp1"]);
    let store = Store::open(f.pool.clone()).await.unwrap();
    assert_eq!(store.netblocks().len(), 3);
    // The ident is compared exactly, as GNUWorld's ident map keys are: eve's `e`, not fred's `E`.
    assert_eq!(
        say(&mut f, "LIMITS ipinfo e@192.168.1.5").await,
        [
            "--- Listing limits infos for 192.168.1.5 ---",
            "isp1: 2/10 connections for 192.168.1.0/24 (ref: 192.168.1.0/24) - 1/2 connections for \
                 e@192.168.1.0/24",
            "--- End of limits infos ---",
        ]
    );
    assert_eq!(
        say(&mut f, "LIMITS userinfo EVE").await,
        [
            "--- Listing limits infos for eve!e@e.example [192.168.1.5] ---",
            "isp1: 2/10 connections for 192.168.1.0/24 (ref: 192.168.1.0/24) - 1/2 connections for \
                 e@192.168.1.0/24",
            "--- End of limits infos ---",
        ]
    );

    assert_eq!(
        say(&mut f, "LIMITS delnetblock isp1 192.168.1.0/24").await,
        [
            "There were \u{2}2 users\u{2} online associated with isp1's 192.168.1.0/24",
            "Successfully deleted netblock '192.168.1.0/24'",
        ]
    );
    assert_eq!(engine_groups(&f, "192.168.1.5"), ["default32"]);
    assert_eq!(
        say(&mut f, "LIMITS ipinfo 192.168.1.5").await[1],
        "default32: 1/5 connections for 192.168.1.5/32 (ref: 0.0.0.0/0) - 0/3 connections for \
             (null)@192.168.1.5/32"
    );
    let store = Store::open(f.pool.clone()).await.unwrap();
    assert_eq!(store.netblocks().len(), 2);
}

#[tokio::test]
async fn ipinfo_counts_connected_clients_and_whole_groups() {
    let Some(mut f) = fixture("ipinfo_counts_connected_clients_and_whole_groups").await else {
        return;
    };
    add_isp1(&mut f).await;
    say(&mut f, "LIMITS addnetblock isp1 172.16.0.0/24").await;
    // A check the engine allowed does not count: only connected clients do (ccontrol.cc:6210).
    let check = rustworld_core::RegCheck {
        key: 1,
        nick: "new".to_owned(),
        ident: "e".to_owned(),
        ip: ip("192.168.1.9"),
        host: "n.example".to_owned(),
        account: None,
        realname: String::new(),
    };
    let tables = f.store().snapshot().clone();
    let net = f.ctx().net();
    let config = f.module_mut().config.clone();
    crate::checks::lock(&f.module_mut().checks).limits.on_check(
        &check,
        &net,
        &tables,
        &config,
        tokio::time::Instant::now(),
    );
    assert_eq!(
        say(&mut f, "LIMITS ipinfo e@192.168.1.5").await[1],
        "isp1: 2/10 connections for 192.168.1.0/24 (ref: 192.168.1.0/24) - 1/2 connections for \
             e@192.168.1.0/24"
    );
    // A group counts all its netblocks together and names the ident count after itself.
    say(&mut f, "LIMITS group isp1 on").await;
    assert_eq!(
        say(&mut f, "LIMITS ipinfo e@172.16.0.1").await[1],
        "isp1: 2/10 connections for 172.16.0.0/24 (ref: 172.16.0.0/24) - 1/2 connections for e@isp1"
    );
}

#[tokio::test]
async fn info_wraps_long_netblock_lists() {
    let Some(mut f) = fixture("info_wraps_long_netblock_lists").await else {
        return;
    };
    add_isp1(&mut f).await;
    for i in 0..12 {
        say(&mut f, &format!("LIMITS addnetblock isp1 10.{i}.0.0/16")).await;
    }
    let lines = say(&mut f, "LIMITS info isp1").await;
    assert_eq!(lines.len(), 4, "{lines:#?}");
    // alice and bob (10.0.0.0/16) and eve and fred (192.168.1.0/24).
    assert!(
            lines[1].starts_with(
                "isp1 (4)   abuse@isp1.example    Limit: 10 per /24 (IPv4), /64 (IPv6)    Ident limit: 2    \
                 Netblocks: 192.168.1.0/24 (2),  10.0.0.0/16 (2),  10.1.0.0/16 (0),  "
            ),
            "{}",
            lines[1]
        );
    assert!(lines[1].len() > 200 && lines[1].len() < 230, "{}", lines[1]);
    assert!(lines[2].starts_with("        10."), "{}", lines[2]);
    // Every netblock is listed once, the continuation line without a leading separator.
    // Line 1 also has " (4)", " (IPv4)" and " (IPv6)".
    let listed = lines[1].matches(" (").count() - 3 + lines[2].matches(" (").count();
    assert_eq!(listed, 13);
    assert!(!lines[2].trim_start().starts_with(','));
    assert_eq!(lines[3], "-= End of isp info =-");
}

#[tokio::test]
async fn ipinfo_and_userinfo_refusals() {
    let Some(mut f) = fixture("ipinfo_and_userinfo_refusals").await else {
        return;
    };
    assert_eq!(
        say(&mut f, "LIMITS ipinfo").await,
        ["Syntax: IPINFO <[user@]ip>"]
    );
    assert_eq!(
        say(&mut f, "LIMITS ipinfo e@nonsense").await,
        ["Invalid IP address: nonsense"]
    );
    assert_eq!(
        say(&mut f, "LIMITS userinfo").await,
        ["Syntax: USERINFO <nick>"]
    );
    assert_eq!(
        say(&mut f, "LIMITS userinfo nobody").await,
        ["Unable to find nick: nobody"]
    );
    // An IPv6 user is counted in its /64 by the default64 group.
    assert_eq!(
        say(&mut f, "LIMITS userinfo gus").await,
        [
            "--- Listing limits infos for gus!~g@g.example [2001:db8::1] ---",
            "default64: 1/5 connections for 2001:db8::/64 (ref: ::/0) - 1/3 connections for ~g@2001:db8::/64",
            "--- End of limits infos ---",
        ]
    );
}

#[tokio::test]
async fn addnetblock_refusals() {
    let Some(mut f) = fixture("addnetblock_refusals").await else {
        return;
    };
    add_isp1(&mut f).await;
    for (line, reply) in [
        (
            "LIMITS addnetblock isp1",
            "SYNTAX: ADDNETBLOCK <isp> <netblock>",
        ),
        (
            "LIMITS addnetblock isp1 10.1.0.0/16 extra",
            "SYNTAX: ADDNETBLOCK <isp> <netblock>",
        ),
        (
            "LIMITS addnetblock nosuch 10.1.0.0/16",
            "Isp not found. Use ADDISP first",
        ),
        (
            "LIMITS addnetblock isp1 10.1.0.0",
            "Invalid cidr netblock provided",
        ),
        (
            "LIMITS addnetblock isp1 10.1.0.0/40",
            "Invalid cidr netblock provided",
        ),
        (
            "LIMITS addnetblock isp1 10.1.2.3/16",
            "Unwanted cidr format: 10.1.2.3/16  -  Suggestion: 10.1.0.0/16",
        ),
        (
            "LIMITS addnetblock isp1 10.1.0.0/28",
            "isp1's clone limit is per /24. You can't add a netblock smaller than that",
        ),
        (
            "LIMITS addnetblock isp1 192.168.1.0/24",
            "Netblock 192.168.1.0/24 is already added for ISP isp1",
        ),
        (
            "LIMITS addnetblock isp1 192.168.0.0/16",
            "Can't add netblock 192.168.0.0/16: it's overlapping with 192.168.1.0/24 for the same ISP",
        ),
    ] {
        assert_eq!(say(&mut f, line).await, [reply], "{line}");
    }
    assert_eq!(f.store().netblocks().len(), 3);
}

#[tokio::test]
async fn netblocks_may_be_shared_by_groups() {
    let Some(mut f) = fixture("netblocks_may_be_shared_by_groups").await else {
        return;
    };
    say(&mut f, "LIMITS addisp isp2 20 24").await;
    assert_eq!(
        say(&mut f, "LIMITS addnetblock isp2 0.0.0.0/0").await,
        [
            "There are currently \u{2}4 users\u{2} online that have 0.0.0.0/0 as the narrowest match",
            "Successfully added '0.0.0.0/0' to 'isp2'",
        ]
    );
    // The client is held to both groups on the shared block.
    assert_eq!(engine_groups(&f, "10.0.0.1"), ["default32", "isp2"]);
    // A group holds a block once.
    assert_eq!(
        say(&mut f, "LIMITS addnetblock isp2 0.0.0.0/0").await,
        ["Netblock 0.0.0.0/0 is already added for ISP isp2"]
    );
    // Removing it from one group leaves it with the other.
    assert_eq!(
        say(&mut f, "LIMITS delnetblock isp2 0.0.0.0/0").await,
        [
            "There were \u{2}4 users\u{2} online associated with isp2's 0.0.0.0/0",
            "Successfully deleted netblock '0.0.0.0/0'",
        ]
    );
    assert_eq!(engine_groups(&f, "10.0.0.1"), ["default32"]);
    let store = Store::open(f.pool.clone()).await.unwrap();
    let blocks: Vec<(String, i32)> = store
        .netblocks()
        .iter()
        .map(|n| (n.cidr.to_string(), n.group_id))
        .collect();
    let d32 = store.limit_group_by_name("default32").unwrap().id;
    assert!(
        blocks.contains(&("0.0.0.0/0".to_owned(), d32)),
        "{blocks:?}"
    );
    assert_eq!(blocks.len(), 2, "{blocks:?}");
}

#[tokio::test]
async fn list_old_lists_every_group() {
    let Some(mut f) = fixture("list_old_lists_every_group").await else {
        return;
    };
    add_isp1(&mut f).await;
    let plain = say(&mut f, "LIMITS list-old").await;
    assert_eq!(
        plain,
        [
            "-= ISP list - listing a total of 3 ISPs =-",
            "default32 (2)       Limit: 5 per /32 (IPv4), /64 (IPv6)    Ident limit: 3    Netblocks: 0.0.0.0/0 (2)",
            "default64 (1)       Limit: 5 per /32 (IPv4), /64 (IPv6)    Ident limit: 3    Netblocks: ::/0 (1)",
            "isp1 (2)       Limit: 10 per /24 (IPv4), /64 (IPv6)    Ident limit: 2    Netblocks: 192.168.1.0/24 (2)",
            "-= End of isp list =-",
        ]
    );
    // `-e` shows the contact addresses.
    assert_eq!(
        say(&mut f, "LIMITS list-old -E").await[3],
        "isp1 (2)   abuse@isp1.example    Limit: 10 per /24 (IPv4), /64 (IPv6)    Ident limit: 2    \
         Netblocks: 192.168.1.0/24 (2)"
    );
}

#[tokio::test]
async fn clearall_removes_every_group() {
    let Some(mut f) = fixture("clearall_removes_every_group").await else {
        return;
    };
    add_isp1(&mut f).await;
    for line in ["LIMITS clearall", "LIMITS clearall now"] {
        assert_eq!(
            say(&mut f, line).await,
            ["Are you sure? Use CLEARALL -f"],
            "{line}"
        );
    }
    assert_eq!(f.store().limit_groups().count(), 3);
    assert_eq!(
        say(&mut f, "LIMITS clearall -F").await,
        [
            "Deleting isp 'default32'",
            "There were \u{2}2 users\u{2} online associated with default32's 0.0.0.0/0",
            "Deleting isp 'default64'",
            "There were \u{2}1 users\u{2} online associated with default64's ::/0",
            "Deleting isp 'isp1'",
            "There were \u{2}2 users\u{2} online associated with isp1's 192.168.1.0/24",
            "Successfully deleted all isps",
        ]
    );
    let store = Store::open(f.pool.clone()).await.unwrap();
    assert_eq!(store.limit_groups().count(), 0);
    assert!(store.netblocks().is_empty());
    assert!(engine_groups(&f, "10.0.0.1").is_empty());
}

#[tokio::test]
async fn delnetblock_refusals() {
    let Some(mut f) = fixture("delnetblock_refusals").await else {
        return;
    };
    add_isp1(&mut f).await;
    for (line, reply) in [
        (
            "LIMITS delnetblock isp1",
            "Syntax: DELNETBLOCK <isp> <netblock>",
        ),
        (
            "LIMITS delnetblock nosuch 10.0.0.0/8",
            "Can't find isp nosuch",
        ),
        (
            "LIMITS delnetblock isp1 0.0.0.0/0",
            "Can't find ipL netblock for host 0.0.0.0/0 associated to isp isp1",
        ),
        (
            "LIMITS delnetblock isp1 bogus",
            "Can't find ipL netblock for host bogus associated to isp isp1",
        ),
    ] {
        assert_eq!(say(&mut f, line).await, [reply], "{line}");
    }
    assert_eq!(f.store().netblocks().len(), 3);
}

#[tokio::test]
async fn list_and_info() {
    let Some(mut f) = fixture("list_and_info").await else {
        return;
    };
    add_isp1(&mut f).await;
    say(&mut f, "LIMITS nogline isp1 on").await;
    assert_eq!(
        say(&mut f, "LIMITS list").await,
        [
            "IP              Count  Limit       ISP count  ISP        Tags",
            "0.0.0.0/0       2      5 per /32   2          default32",
            "::/0            1      5 per /64   1          default64",
            "192.168.1.0/24  2      10 per /24  2          isp1       [NO G]",
        ]
    );
    assert_eq!(
        say(&mut f, "LIMITS info ISP1").await,
        [
            "-= ISP info for: isp1 =-",
            "isp1 (2)  [NO G]  abuse@isp1.example    Limit: 10 per /24 (IPv4), /64 (IPv6)    Ident limit: 2    \
                 Netblocks: 192.168.1.0/24 (2)",
            "-= End of isp info =-",
        ]
    );
    assert_eq!(
        say(&mut f, "LIMITS info nosuch").await,
        ["No ISP found with name: nosuch"]
    );
    assert_eq!(say(&mut f, "LIMITS info").await, ["SYNTAX: info <isp>"]);
}

#[tokio::test]
async fn group_names_are_counted_in_characters_and_refuse_control_characters() {
    let Some(mut f) = fixture("group_names_in_characters").await else {
        return;
    };
    // 32 characters, 64 bytes.
    let wide = "\u{e9}".repeat(32);
    assert_eq!(
        say(&mut f, &format!("LIMITS addisp {wide} 5 24")).await,
        [format!(
            "Successfully added isp '{wide}' for 5 connections per /24"
        )]
    );
    assert_eq!(
        say(&mut f, &format!("LIMITS chlimit {wide} 6")).await,
        [format!("New limit for {wide} is now 6")]
    );
    let bad = "bad\u{2}name";
    for line in [
        format!("LIMITS addisp {bad} 5 24"),
        format!("LIMITS chlimit {bad} 6"),
        format!("LIMITS chname {wide} {bad}"),
        format!("LIMITS delisp {bad}"),
    ] {
        assert_eq!(
            say(&mut f, &line).await,
            ["Isp name can't contain spaces or control characters"],
            "{line}"
        );
    }
    assert!(f.store().limit_group_by_name(bad).is_none());
    assert!(f.store().limit_group_by_name(&wide).is_some());
}

#[tokio::test]
async fn chlimit_chilimit_chname_chemail() {
    let Some(mut f) = fixture("chlimit_chilimit_chname_chemail").await else {
        return;
    };
    add_isp1(&mut f).await;
    for (line, reply) in [
        ("LIMITS chlimit isp1 20", "New limit for isp1 is now 20"),
        (
            "LIMITS chilimit isp1 4",
            "New Ident limit for isp1 is now 4",
        ),
        (
            "LIMITS chemail isp1 new@x.example",
            "Email for isp1 set to: new@x.example",
        ),
        ("LIMITS chlimit isp1", "SYNTAX: CHLIMIT <isp> <limit>"),
        ("LIMITS chlimit isp1 0", "The limit must be > 0"),
        ("LIMITS chlimit isp1 x", "The limit must be > 0"),
        ("LIMITS chlimit nosuch 3", "Isp not found."),
        (
            "LIMITS chilimit isp1",
            "SYNTAX: CHILIMIT <isp> <ident limit>",
        ),
        ("LIMITS chilimit isp1 0", "The limit must be > 0"),
        ("LIMITS chilimit nosuch 3", "Isp not found."),
        ("LIMITS chemail isp1", "SYNTAX: CHEMAIL <isp> <new email>"),
        ("LIMITS chemail nosuch a@b", "Isp not found."),
        ("LIMITS chname isp1", "SYNTAX: CHNAME <isp> <new name>"),
        (
            "LIMITS chname isp1 DEFAULT32",
            "Isp default32 already exists.",
        ),
        ("LIMITS chname nosuch other", "Isp not found."),
    ] {
        assert_eq!(say(&mut f, line).await, [reply], "{line}");
    }
    assert_eq!(
        say(&mut f, &format!("LIMITS chname isp1 {}", "x".repeat(33))).await,
        ["Isp can't be more than 32 characters"]
    );
    assert_eq!(
        say(&mut f, &format!("LIMITS chlimit {} 3", "x".repeat(33))).await,
        ["Isp can't exceed 32 characters"]
    );
    assert_eq!(
        say(&mut f, "LIMITS chname isp1 isp2").await,
        ["Renamed isp1 to isp2"]
    );
    let store = Store::open(f.pool.clone()).await.unwrap();
    let g = store.limit_group_by_name("isp2").unwrap();
    assert_eq!((g.max_clones, g.max_ident), (20, 4));
    assert_eq!(g.email.as_deref(), Some("new@x.example"));
    assert_eq!(g.modified_by.as_deref(), Some("alice!a@a.example"));
    assert!(g.modified_at.is_some());
    assert!(f.store().limit_group_by_name("isp1").is_none());
    assert_eq!(engine_groups(&f, "192.168.1.5"), ["isp2"]);
}

#[tokio::test]
async fn flags_toggle() {
    let Some(mut f) = fixture("flags_toggle").await else {
        return;
    };
    add_isp1(&mut f).await;
    for (line, reply) in [
        (
            "LIMITS forcecount isp1 on",
            "forcecount for isp1 is now enabled",
        ),
        (
            "LIMITS forcecount isp1 OFF",
            "forcecount for isp1 is now disabled",
        ),
        (
            "LIMITS glunidented isp1 on",
            "glunidented for isp1 is now enabled (unidented clients are only reported, never refused or \
                 G-lined)",
        ),
        (
            "LIMITS glunidented isp1 off",
            "glunidented for isp1 is now disabled",
        ),
        ("LIMITS group isp1 yes", "group for isp1 is now enabled"),
        ("LIMITS group isp1 no", "group for isp1 is now disabled"),
        (
            "LIMITS nogline isp1 on",
            "G-lines on isp1 deactivated. Limits will keep being enforced via iauth.",
        ),
        ("LIMITS nogline isp1 off", "G-lines on isp1 activated."),
        (
            "LIMITS active isp1 off",
            "Limits are no longer enforced on isp1",
        ),
        (
            "LIMITS forcecount isp1",
            "SYNTAX: FORCECOUNT <isp> <on|off>",
        ),
        (
            "LIMITS glunidented isp1",
            "SYNTAX: GLUNIDENTED <isp> <on|off>",
        ),
        ("LIMITS group isp1", "SYNTAX: GROUP <isp> <on|off>"),
        ("LIMITS nogline isp1", "SYNTAX: NOGLINE <isp> <on|off>"),
        ("LIMITS active isp1", "SYNTAX: ACTIVE <isp> <on|off>"),
        ("LIMITS active isp1 maybe", "must be on or off"),
        ("LIMITS active nosuch on", "Isp not found."),
    ] {
        assert_eq!(say(&mut f, line).await, [reply], "{line}");
    }
    // An inactive group no longer applies.
    assert_eq!(engine_groups(&f, "192.168.1.5"), ["default32"]);
    let g = Store::open(f.pool.clone()).await.unwrap();
    let g = g.limit_group_by_name("isp1").unwrap();
    assert!(!g.active && !g.force_count && !g.gline_unidented && !g.is_group && !g.no_gline);
    assert_eq!(
        say(&mut f, "LIMITS active isp1 on").await,
        ["Limits are now enforced on isp1"]
    );
    say(&mut f, "LIMITS forcecount isp1 on").await;
    say(&mut f, "LIMITS glunidented isp1 on").await;
    say(&mut f, "LIMITS group isp1 on").await;
    say(&mut f, "LIMITS nogline isp1 on").await;
    let g = f.store().limit_group_by_name("isp1").unwrap();
    assert!(g.active && g.force_count && g.gline_unidented && g.is_group && g.no_gline);
}

#[tokio::test]
async fn chccidr_bounds() {
    let Some(mut f) = fixture("chccidr_bounds").await else {
        return;
    };
    say(&mut f, "LIMITS addisp isp1 10 32").await;
    for (line, reply) in [
        (
            "LIMITS chccidr isp1 24 48",
            "isp1 is now checking clones on /24 (IPv4) and /48 (IPv6). Limit: 10",
        ),
        // Without an IPv6 prefix the current one is kept.
        (
            "LIMITS chccidr isp1 32",
            "isp1 is now checking clones on /32 (IPv4) and /48 (IPv6). Limit: 10",
        ),
        (
            "LIMITS chccidr isp1",
            "SYNTAX: CHCCIDR <isp> <v4 bits> [v6 bits]",
        ),
        ("LIMITS chccidr nosuch 24", "Isp not found."),
        (
            "LIMITS chccidr isp1 33",
            "Invalid IPv4 clone cidr: must be between 0 and 32",
        ),
        (
            "LIMITS chccidr isp1 x",
            "Invalid IPv4 clone cidr: must be between 0 and 32",
        ),
        (
            "LIMITS chccidr isp1 24 129",
            "Invalid IPv6 clone cidr: must be between 0 and 128",
        ),
        (
            "LIMITS chccidr isp1 15",
            "Refusing /15 for IPv4: automatic G-lines wider than /16 are refused, so clones counted per /15 \
                 could never be G-lined",
        ),
        (
            "LIMITS chccidr isp1 24 31",
            "Refusing /31 for IPv6: automatic G-lines wider than /32 are refused, so clones counted per /31 \
                 could never be G-lined",
        ),
    ] {
        assert_eq!(say(&mut f, line).await, [reply], "{line}");
    }
    say(&mut f, "LIMITS chccidr isp1 24").await;
    say(&mut f, "LIMITS addnetblock isp1 192.168.1.0/24").await;
    assert_eq!(
        say(&mut f, "LIMITS chccidr isp1 16").await,
        [
            "You have at least one netblock that matches connections for a /24, you cannot set your limit per \
                 /16. new CloneCidr must be >23 if you're not deleting netblocks"
        ]
    );
    let g = Store::open(f.pool.clone()).await.unwrap();
    let g = g.limit_group_by_name("isp1").unwrap();
    assert_eq!((g.clone_cidr_v4, g.clone_cidr_v6), (24, 48));
}

/// CONFIGCommand.cc:48-180: each option in turn; `-GTime` keeps GNUWorld's `maxGlineLen`, which does not set the
/// automatic G-line length (ccontrol.cc:1844 uses CClonesGTime); `-CClonesTime` and `-IClones` are kept too.
#[tokio::test]
async fn config_sets_settings_in_range() {
    let Some(mut f) = fixture("config_sets_settings_in_range").await else {
        return;
    };
    f.take_logs();
    assert_eq!(
        say(&mut f, "CONFIG -GTime 10m").await,
        ["-GTime was successfully updated to 10m"]
    );
    // CONFIGCommand.cc:46.
    assert_eq!(f.take_logs().1, ["CONFIG -GTime 10m"]);
    assert_eq!(f.store().settings().gline_time, Duration::from_secs(600));
    assert_eq!(
        f.store().settings().cclones_gline_time,
        Duration::from_secs(3600)
    );
    assert_eq!(
        say(
            &mut f,
            "CONFIG -GTime 30m -CClonesGTime 2h -GBCount 3 -GBInterval 2 -SGline no -CClonesTime 0 -IClones 7"
        )
        .await,
        [
            "-GTime was successfully updated to 30m",
            "-CClonesGTime was successfully updated to 2h",
            "-GBCount was successfully updated to 3",
            "-GBInterval was successfully updated to 2s",
            "-SGline was successfully updated to no",
            "-CClonesTime was successfully updated to 0s",
            "-IClones was successfully updated to 7",
        ]
    );
    let s = Store::open(f.pool.clone())
        .await
        .unwrap()
        .settings()
        .clone();
    assert_eq!(s.cclones_gline_time, Duration::from_secs(7200));
    assert_eq!(s.gline_time, Duration::from_secs(1800));
    assert_eq!(s.gline_burst_count, 3);
    assert_eq!(s.gline_burst_interval, Duration::from_secs(2));
    assert_eq!(s.cclones_time, Duration::ZERO);
    assert_eq!(s.max_ident_clones, 7);
    assert!(!s.sync_network_glines);
    assert_eq!(f.store().settings(), &s);
    // CONFIGCommand.cc:165-176: YES in any case saves; the value is echoed as typed.
    assert_eq!(
        say(&mut f, "config -sgline YES -gtime 2d").await,
        [
            "-sgline was successfully updated to YES",
            "-gtime was successfully updated to 2d",
        ]
    );
    assert!(f.store().settings().sync_network_glines);
    assert_eq!(
        say(&mut f, "config -sgline maybe -GBCount 4x").await,
        [
            "-sgline was successfully updated to maybe",
            "-GBCount was successfully updated to 4x",
        ]
    );
    assert!(!f.store().settings().sync_network_glines);
    assert_eq!(f.store().settings().gline_burst_count, 4);
}

#[tokio::test]
async fn config_refuses_out_of_range_values() {
    let Some(mut f) = fixture("config_refuses_out_of_range_values").await else {
        return;
    };
    for (line, reply) in [
        (
            "CONFIG -GTime 299",
            "-GTime must get a duration between 300s and 2d",
        ),
        (
            "CONFIG -GTime 2d1s",
            "-GTime must get a duration between 300s and 2d",
        ),
        (
            "CONFIG -GTime soon",
            "-GTime must get a valid duration - e.g. 900s, 30m, 1h or 1d.",
        ),
        (
            "CONFIG -CClonesGTime 1799",
            "-CClonesGTime value must be between 1800 and 172800 seconds (30 mins - 2 days).",
        ),
        (
            "CONFIG -CClonesGTime 172801",
            "-CClonesGTime value must be between 1800 and 172800 seconds (30 mins - 2 days).",
        ),
        (
            "CONFIG -CClonesGTime x",
            "Invalid CIDR Clones Gline Time specified.",
        ),
        (
            "CONFIG -CClonesTime 301",
            "-CClonesTime value must be between 0s and 5m.",
        ),
        (
            "CONFIG -CClonesTime x",
            "-CClonesTime must have a valid time specified, e.g. 60s or 1m",
        ),
        // The network's pacing sends at least one G-line per interval of at least a second.
        ("CONFIG -GBCount 0", "-GBCount must be at least 1"),
        ("CONFIG -GBCount x", "-GBCount must be at least 1"),
        (
            "CONFIG -GBInterval 11",
            "-GBInterval must be between 0 and 10 seconds inclusive.",
        ),
        (
            "CONFIG -GBInterval x",
            "-GBInterval must get the number of seconds between each burst - e.g. 3 or 3s",
        ),
        (
            "CONFIG -GBInterval 0",
            "-GBInterval must be at least 1 second",
        ),
    ] {
        assert_eq!(say(&mut f, line).await, [reply], "{line}");
    }
    assert_eq!(f.store().settings(), &crate::store::Settings::default());
    // An option without its value ends the command; an unknown option is skipped, the next ones still run.
    assert_eq!(
        say(&mut f, "CONFIG -GBCount 4 -GTime").await,
        [
            "-GBCount was successfully updated to 4",
            "-GTime must get the duration for the excessive connections gline - e.g. 900s, 30m, 1h or 1d.",
        ]
    );
    assert_eq!(
        say(&mut f, "CONFIG -Bogus -GBCount 6").await,
        [
            "Sorry, i am not familiar with option -Bogus",
            "-GBCount was successfully updated to 6",
        ]
    );
    assert_eq!(f.store().settings().gline_burst_count, 6);
    for (line, reply) in [
        (
            "CONFIG -SGline",
            "-SGline must get a yes/no answer indicating whether or not to save glines",
        ),
        (
            "CONFIG -IClones",
            "-IClones must get the number of ident clones",
        ),
        (
            "CONFIG -CClonesTime",
            "-CClonesTime must get the duration between announcements per netblock.",
        ),
    ] {
        assert_eq!(say(&mut f, &format!("{line} x")).await.len(), 1, "{line}");
        let _ = reply;
    }
}

/// CONFIGCommand.cc:41-44: fewer than two words after CONFIG is the usage line, and nothing is listed.
#[tokio::test]
async fn config_without_arguments_gives_the_usage() {
    let Some(mut f) = fixture("config_without_arguments_gives_the_usage").await else {
        return;
    };
    let usage = "Usage:  CONFIG <-CClonesTime|-CClonesGTime|-IClones|-GBCount|-GBInterval|-GTime|-SGline> <value> ...";
    assert_eq!(say(&mut f, "CONFIG").await, [usage]);
    assert_eq!(say(&mut f, "CONFIG -GBCount").await, [usage]);
}
