//! LIMITS texts held to GNUWorld's (parity ledger 2, T6): the flag values, the reload line, CHCCIDR, the netblock
//! replies, `list`, `list-old` and `info`, and the `userinfo` / `ipinfo` counters. GNUWorld paths are relative to
//! `mod.ccontrol`.

use super::{add_isp1, engine_groups, fixture, say};
use crate::store::Store;

/// LIMITSCommand.cc:123-313: the flag subcommands take `yes`/`no` (the port also takes `on`/`off`), say
/// `<yes|no>` in their syntax and `must be yes or no` to anything else; each change is preceded by reloadIpLisp's
/// `Reloaded %d netblock%s for %s` (ccontrol.cc:5061-5062), and GLUNIDENTED's reply is GNUWorld's, with no note
/// (LIMITSCommand.cc:279-280).
#[tokio::test]
async fn flags_take_yes_or_no_and_reload_the_netblocks() {
    let Some(mut f) = fixture("flags_take_yes_or_no_and_reload_the_netblocks").await else {
        return;
    };
    add_isp1(&mut f).await;
    let reloaded = "Reloaded 1 netblock for isp1";
    let long = format!("LIMITS active {} yes", "x".repeat(33));
    for (line, reply) in [
        (
            "LIMITS forcecount isp1 yes",
            "forcecount for isp1 is now enabled",
        ),
        (
            "LIMITS forcecount isp1 NO",
            "forcecount for isp1 is now disabled",
        ),
        (
            "LIMITS glunidented isp1 yes",
            "glunidented for isp1 is now enabled",
        ),
        (
            "LIMITS glunidented isp1 no",
            "glunidented for isp1 is now disabled",
        ),
        ("LIMITS group isp1 YES", "group for isp1 is now enabled"),
        ("LIMITS group isp1 no", "group for isp1 is now disabled"),
        (
            "LIMITS nogline isp1 yes",
            "G-lines on isp1 deactivated. Limits will keep being enforced via iauth.",
        ),
        ("LIMITS nogline isp1 no", "G-lines on isp1 activated."),
        // on/off are taken too.
        (
            "LIMITS active isp1 off",
            "Limits are no longer enforced on isp1",
        ),
    ] {
        assert_eq!(say(&mut f, line).await, [reloaded, reply], "{line}");
    }
    for (line, reply) in [
        (
            "LIMITS forcecount isp1",
            "SYNTAX: FORCECOUNT <isp> <yes|no>",
        ),
        (
            "LIMITS glunidented isp1",
            "SYNTAX: GLUNIDENTED <isp> <yes|no>",
        ),
        ("LIMITS group isp1", "SYNTAX: GROUP <isp> <yes|no>"),
        ("LIMITS nogline isp1", "SYNTAX: NOGLINE <isp> <yes|no>"),
        ("LIMITS active isp1", "SYNTAX: ACTIVE <isp> <yes|no>"),
        ("LIMITS active isp1 maybe", "must be yes or no"),
        ("LIMITS active nosuch yes", "Isp not found."),
        (long.as_str(), "Isp can't exceed 32 characters"),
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
        [reloaded, "Limits are now enforced on isp1"]
    );
    for flag in ["forcecount", "glunidented", "group", "nogline"] {
        say(&mut f, &format!("LIMITS {flag} isp1 on")).await;
    }
    let g = f.store().limit_group_by_name("isp1").unwrap();
    assert!(g.active && g.force_count && g.gline_unidented && g.is_group && g.no_gline);

    // `netblock%s`: plural for none and for several (ccontrol.cc:5061).
    say(&mut f, "LIMITS addisp bare 5 32").await;
    assert_eq!(
        say(&mut f, "LIMITS group bare yes").await,
        [
            "Reloaded 0 netblocks for bare",
            "group for bare is now enabled"
        ]
    );
    say(&mut f, "LIMITS addnetblock isp1 172.16.0.0/24").await;
    assert_eq!(
        say(&mut f, "LIMITS group ISP1 no").await,
        [
            "Reloaded 2 netblocks for isp1",
            "group for isp1 is now disabled"
        ]
    );
}

/// LIMITSCommand.cc:314-340 and ipLcidrChangeCheck (ccontrol.cc:5948-5974): GNUWorld's syntax, range refusal,
/// netblock refusal, the reload line and `%s is now checking clones on /%ds. Limit: %d`. A group holds a prefix per
/// family (agreed deviation), so one cidr up to 32 sets the IPv4 prefix and one above 32 the IPv6 prefix, and an
/// optional second cidr sets the IPv6 prefix with the IPv4 one, both named in the reply.
#[tokio::test]
async fn chccidr_texts() {
    let Some(mut f) = fixture("chccidr_texts").await else {
        return;
    };
    say(&mut f, "LIMITS addisp isp1 10 32").await;
    let reloaded = "Reloaded 0 netblocks for isp1";
    for (line, reply, cidrs) in [
        (
            "LIMITS chccidr isp1 24 48",
            "isp1 is now checking clones on /24s (IPv4) and /48s (IPv6). Limit: 10",
            (24, 48),
        ),
        (
            "LIMITS chccidr isp1 32",
            "isp1 is now checking clones on /32s. Limit: 10",
            (32, 48),
        ),
        (
            "LIMITS chccidr ISP1 56",
            "isp1 is now checking clones on /56s. Limit: 10",
            (32, 56),
        ),
    ] {
        assert_eq!(say(&mut f, line).await, [reloaded, reply], "{line}");
        let g = f.store().limit_group_by_name("isp1").unwrap();
        assert_eq!((g.clone_cidr_v4, g.clone_cidr_v6), cidrs, "{line}");
    }
    let range = "Invalid cidr range. Must be between 8-128";
    let long = format!("LIMITS chccidr {} 24", "x".repeat(33));
    for (line, reply) in [
        (
            "LIMITS chccidr isp1",
            "SYNTAX: CHCCIDR <isp> <new CloneCidr> [IPv6 CloneCidr]",
        ),
        ("LIMITS chccidr nosuch 24", "Isp not found."),
        (long.as_str(), "Isp can't exceed 32 characters"),
        ("LIMITS chccidr isp1 x", range),
        ("LIMITS chccidr isp1 7", range),
        ("LIMITS chccidr isp1 129", range),
        ("LIMITS chccidr isp1 24 200", range),
        // Port refusals: the IPv4 prefix of two, and prefixes wider than an automatic G-line may be.
        (
            "LIMITS chccidr isp1 33 64",
            "Invalid IPv4 clone cidr: must be between 8 and 32",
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
    assert_eq!(
        say(&mut f, "LIMITS chccidr isp1 28").await,
        [
            "Reloaded 1 netblock for isp1",
            "isp1 is now checking clones on /28s. Limit: 10"
        ]
    );
    let g = Store::open(f.pool.clone()).await.unwrap();
    let g = g.limit_group_by_name("isp1").unwrap();
    assert_eq!((g.clone_cidr_v4, g.clone_cidr_v6), (28, 56));
}

/// LIMITSCommand.cc:92-97 and insertIpLisp (ccontrol.cc:5213-5216): an existing name is refused before the clone
/// cidr is looked at.
#[tokio::test]
async fn addisp_refuses_an_existing_name_first() {
    let Some(mut f) = fixture("addisp_refuses_an_existing_name_first").await else {
        return;
    };
    assert_eq!(
        say(&mut f, "LIMITS addisp DEFAULT32 5 200").await,
        ["An isp already exists with that name."]
    );
}

/// insertIpLnb (ccontrol.cc:5739-5752, 5838-5851): the `':' *or* '.'` refusal of an address written with both, and
/// the reassigned tail of both forms of the netblock reply. GNUWorld declares `reassignedcount` (ccontrol.cc:5688) and
/// never counts it, so the tail always says 0.
#[tokio::test]
async fn addnetblock_texts() {
    let Some(mut f) = fixture("addnetblock_texts").await else {
        return;
    };
    add_isp1(&mut f).await;
    assert_eq!(
        say(&mut f, "LIMITS addnetblock isp1 ::ffff:192.168.2.0/120").await,
        ["LIMITS command only accepts ':' *or* '.' chars, not both"]
    );
    assert_eq!(f.store().netblocks().len(), 3);
    say(&mut f, "LIMITS addisp fc 50 16").await;
    say(&mut f, "LIMITS forcecount fc yes").await;
    assert_eq!(
        say(&mut f, "LIMITS addnetblock fc 192.168.0.0/16").await,
        [
            "There are currently \u{2}2 users\u{2} online that match 192.168.0.0/16. 0 users were reassigned from \
             other netblocks",
            "Successfully added '192.168.0.0/16' to 'fc'",
        ]
    );
}

/// listIpLExceptions (ccontrol.cc:5161-5199): the header `%-31s  %-5s  %-13s  %-9s  %-20s  %-10s` and a row per
/// netblock `%-31s  %-5d  %4d %-8s  %-9d  %-20s %-s`, the limit `per /<cidr>` or `total`, the tags each led by a space.
#[tokio::test]
async fn list_has_gnuworlds_columns() {
    let Some(mut f) = fixture("list_has_gnuworlds_columns").await else {
        return;
    };
    add_isp1(&mut f).await;
    say(&mut f, "LIMITS nogline isp1 yes").await;
    assert_eq!(
        say(&mut f, "LIMITS list").await,
        [
            "IP                               Count  Limit          ISP count  ISP                   Tags      ",
            "0.0.0.0/0                        2         5 per /32   2          default32            ",
            "::/0                             1         5 per /64   1          default64            ",
            "192.168.1.0/24                   2        10 per /24   2          isp1                  [NO G]",
        ]
    );
    say(&mut f, "LIMITS group isp1 yes").await;
    say(&mut f, "LIMITS addnetblock isp1 172.16.0.0/24").await;
    let lines = say(&mut f, "LIMITS list").await;
    assert_eq!(
        lines[3..],
        [
            "172.16.0.0/24                    0        10 total     2          isp1                  [NO G] [group]",
            "192.168.1.0/24                   2        10 total     2          isp1                  [NO G] [group]",
        ]
    );
}

/// listIpLExceptionsOld (ccontrol.cc:5089-5159): `<name> (<count>) <tags>  <email>    Limit: <n> per /<cidr>`, then
/// `    Netblocks: ` and the blocks, with no ident limit; `-e` adds the email. A group of one family shows that family's
/// prefix, as GNUWorld's one-family ISPs do; one with netblocks of both families, or none, shows both (agreed
/// deviation).
#[tokio::test]
async fn list_old_and_info_have_gnuworlds_line() {
    let Some(mut f) = fixture("list_old_and_info_have_gnuworlds_line").await else {
        return;
    };
    add_isp1(&mut f).await;
    say(&mut f, "LIMITS addisp empty 3 24").await;
    assert_eq!(
        say(&mut f, "LIMITS list-old").await,
        [
            "-= ISP list - listing a total of 4 ISPs =-",
            "default32 (2)       Limit: 5 per /32    Netblocks: 0.0.0.0/0 (2)",
            "default64 (1)       Limit: 5 per /64    Netblocks: ::/0 (1)",
            "isp1 (2)       Limit: 10 per /24    Netblocks: 192.168.1.0/24 (2)",
            "empty (0)       Limit: 3 per /24 (IPv4), /64 (IPv6)    Netblocks: ",
            "-= End of isp list =-",
        ]
    );
    assert_eq!(
        say(&mut f, "LIMITS list-old -E").await[3],
        "isp1 (2)   abuse@isp1.example    Limit: 10 per /24    Netblocks: 192.168.1.0/24 (2)"
    );
    say(&mut f, "LIMITS nogline isp1 yes").await;
    say(&mut f, "LIMITS addnetblock isp1 2001:db8::/32").await;
    assert_eq!(
        say(&mut f, "LIMITS info ISP1").await,
        [
            "-= ISP info for: isp1 =-",
            "isp1 (3)  [NO G]  abuse@isp1.example    Limit: 10 per /24 (IPv4), /64 (IPv6)    Netblocks: \
             2001:db8::/32 (1),  192.168.1.0/24 (2)",
            "-= End of isp info =-",
        ]
    );
    say(&mut f, "LIMITS group isp1 yes").await;
    assert_eq!(
        say(&mut f, "LIMITS info isp1").await[1],
        "isp1 (3)  [NO G] [group]  abuse@isp1.example    Limit: 10 total    Netblocks: 2001:db8::/32 (1),  \
         192.168.1.0/24 (2)"
    );
    assert_eq!(
        say(&mut f, "LIMITS info nosuch").await,
        ["No ISP found with name: nosuch"]
    );
    assert_eq!(say(&mut f, "LIMITS info").await, ["SYNTAX: info <isp>"]);
}

/// listIpLExceptionsOld (ccontrol.cc:5133-5146): past 200 characters the line is sent and the next starts with eight
/// spaces and no separator.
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
            "isp1 (4)   abuse@isp1.example    Limit: 10 per /24    Netblocks: 192.168.1.0/24 (2),  \
             10.0.0.0/16 (2),  10.1.0.0/16 (0),  "
        ),
        "{}",
        lines[1]
    );
    assert!(lines[1].len() > 200 && lines[1].len() < 230, "{}", lines[1]);
    assert!(lines[2].starts_with("        10."), "{}", lines[2]);
    // Every netblock is listed once; line 1 also has " (4)".
    let listed = lines[1].matches(" (").count() - 1 + lines[2].matches(" (").count();
    assert_eq!(listed, 13);
    assert!(!lines[2].trim_start().starts_with(','));
    assert_eq!(lines[3], "-= End of isp info =-");
}

/// ipLipInfo (ccontrol.cc:5321-5417): with no clients of that ident (or no ident, `(null)`) the ident counter is
/// `0/0`, GNUWorld's limit being read only from an existing entry (ccontrol.cc:5361-5366); an IPv6 address is counted
/// in its /64, shown as `IPCIDRMinIP` prints it (`2001:db8::/64`).
#[tokio::test]
async fn ipinfo_counters_and_the_ipv6_block() {
    let Some(mut f) = fixture("ipinfo_counters_and_the_ipv6_block").await else {
        return;
    };
    assert_eq!(
        say(&mut f, "LIMITS ipinfo 2001:db8::5").await,
        [
            "--- Listing limits infos for 2001:db8::5 ---",
            "default64: 1/5 connections for 2001:db8::/64 (ref: ::/0) - 0/0 connections for (null)@2001:db8::/64",
            "--- End of limits infos ---",
        ]
    );
    assert_eq!(
        say(&mut f, "LIMITS ipinfo ~g@2001:db8::5").await[1],
        "default64: 1/5 connections for 2001:db8::/64 (ref: ::/0) - 1/3 connections for ~g@2001:db8::/64"
    );
    assert_eq!(
        say(&mut f, "LIMITS ipinfo nobody@2001:db8:0:1::5").await[1],
        "default64: 0/5 connections for 2001:db8:0:1::/64 (ref: ::/0) - 0/0 connections for \
         nobody@2001:db8:0:1::/64"
    );
}
