//! Tests of the G-line checks and mask forms, the oper addresses and the shared helpers.

use rustworld_mesh::testkit::StateBuilder;

use super::mask::RemovalRefusal;
use super::*;

const HOUR: u64 = 3600;
const DAY: u64 = 86_400;

fn mask(s: &str) -> UserHostMask {
    UserHostMask::parse(s).unwrap()
}

fn ip(s: &str) -> IpAddr {
    s.parse().unwrap()
}

/// An oper address step for a check that has no oper address.
fn no_oper_ip() -> OperIpStep {
    panic!("asked about an oper address")
}

/// The refusal of a GLINE `r`, empty when it is sent.
fn refusal(r: Result<Vec<String>, Vec<String>>) -> Vec<String> {
    r.err().unwrap_or_default()
}

fn check(m: &str, secs: u64) -> GlineCheck {
    check_gline(&mask(m), secs, 1)
}

fn gline(m: &str, secs: u64) -> Vec<String> {
    refusal(gline_refusal(&check(m, secs), no_oper_ip))
}

/// FORCEGLINE `-fu` by an SMT.
fn force_fu(m: &str, secs: u64) -> Vec<String> {
    refusal(forcegline_refusal(&check(m, secs), true, true, no_oper_ip))
}

fn refused(line: &str) -> Vec<String> {
    vec![line.to_owned(), FIX_ALL.to_owned()]
}

#[test]
fn plan_mask_takes_user_at_host_and_fixes_a_bare_at() {
    let (m, parsed) = plan_mask("~u@10.1.2.3").unwrap();
    assert_eq!(m, "~u@10.1.2.3");
    assert_eq!(parsed, mask("~u@10.1.2.3"));
    let (m, parsed) = plan_mask("@host.example").unwrap();
    assert_eq!(m, "*@host.example");
    assert_eq!(parsed, mask("*@host.example"));
}

#[test]
fn plan_mask_refuses_other_forms_with_glines_reasons() {
    for (target, refusal, reason) in [
        (
            "#chan",
            MaskRefusal::Channel,
            "Please use the CHANGLINE command to gline channels",
        ),
        (
            "u@#host",
            MaskRefusal::HashInHost,
            "Nice try, but i dont think glining that host is such a good idea",
        ),
        (
            "$Rbot*",
            MaskRefusal::Realname,
            "Please use SGLINE to set this gline",
        ),
        (
            "carol",
            MaskRefusal::NotUserHost,
            "the mask must be user@host",
        ),
        ("u!x@host", MaskRefusal::BadHost, BAD_HOST),
    ] {
        assert_eq!(plan_mask(target), Err(refusal), "{target}");
        assert_eq!(refusal.reason(), reason);
    }
}

#[test]
fn removal_refusals_are_remglines() {
    assert_eq!(removal_refusal("*@10.9.9.9"), None);
    assert_eq!(removal_refusal("u@host.example"), None);
    assert_eq!(removal_refusal("*@10.1.2.0/24"), None);
    assert_eq!(removal_refusal("*@2001:db8:1::/48"), None);
    for (m, refusal, reason) in [
        (
            "#bad",
            RemovalRefusal::Channel,
            "Please use REMGCHAN to remove a BADCHAN gline",
        ),
        (
            "$Rx",
            RemovalRefusal::Realname,
            "Please use REMSGLINE to remove a realname gline",
        ),
        (
            "host",
            RemovalRefusal::NotUserHost,
            "Invalid G-line. Please specify a user@. i.e: REMGLINE *@ip",
        ),
        (
            "@host",
            RemovalRefusal::NotUserHost,
            "Invalid G-line. Please specify a user@. i.e: REMGLINE *@ip",
        ),
    ] {
        assert_eq!(removal_refusal(m), Some(refusal), "{m}");
        assert_eq!(refusal.reason(), reason);
    }
    // What GLINE refuses as too wide is REMSGLINE's to remove.
    for m in [
        "*@*",
        "*@10.0.0.0/4",
        "*@10.1.0.0/16",
        "*@10.1.*",
        "*@2001:db8::/47",
        "u@*.example",
        "*@::/64",
    ] {
        assert_eq!(removal_refusal(m), Some(RemovalRefusal::TooWide), "{m}");
    }
    assert_eq!(
        RemovalRefusal::TooWide.reason(),
        "Please use REMSGLINE to remove this gline"
    );
}

#[test]
fn removals_look_blocks_up_written_canonically() {
    assert_eq!(canonical_block("*@10.1.2.3/24"), "*@10.1.2.0/24");
    assert_eq!(canonical_block("*@2001:DB8:0::/48"), "*@2001:db8::/48");
    assert_eq!(canonical_block("*@10.1.2.3"), "*@10.1.2.3");
    assert_eq!(canonical_block("*@host/24"), "*@host/24");
    assert_eq!(canonical_block("10.1.2.3/24"), "10.1.2.0/24");
}

#[test]
fn a_plain_gline_passes() {
    assert!(gline("user@host.example", 3 * DAY).is_empty());
    assert!(gline("*@10.1.2.3", 3 * DAY).is_empty());
    assert!(gline("~*@10.1.2.3", HOUR).is_empty());
    assert!(gline("*@2001:db8::1", 3 * DAY).is_empty());
}

#[test]
fn gline_time_limits() {
    assert_eq!(
        gline("user@host.example", 3 * DAY + 1),
        refused("Please use FORCEGLINE to gline for that amount of time")
    );
    assert_eq!(
        gline("user@host.example", 100 * DAY + 1),
        refused("Glining for more than 8640000 seconds is not allowed.")
    );
}

#[test]
fn wildcard_hosts_have_shorter_limits() {
    let wild = "Wildcard gline for more than 86400 seconds (or more than 7200 without ident), please use \
                    FORCEGLINE instead";
    assert!(gline("*@*.example", 2 * HOUR).is_empty());
    assert_eq!(gline("*@*.example", 2 * HOUR + 1), refused(wild));
    // Only `*` makes a host a wildcard one.
    assert!(gline("?*@host?.example", 3 * DAY).is_empty());
    // An IPv4 glob and an address block are wildcard hosts too.
    assert_eq!(gline("*@10.1.2.*", 2 * HOUR + 1), refused(wild));
    assert!(gline("*@10.1.2.*", 2 * HOUR).is_empty());
    // IPv6 masks have no wildcard limit.
    assert!(gline("*@2001:db8:1:2::/64", 3 * DAY).is_empty());
}

#[test]
fn a_wildcard_host_with_an_ident_is_too_wide() {
    for m in ["user@*.example", "~*@10.1.2.*", "u@10.1.2.0/24", "?u@*"] {
        assert_eq!(gline(m, HOUR), refused(TOO_WIDE), "{m}");
        assert_eq!(force_fu(m, HOUR), refused(TOO_WIDE), "{m}");
    }
    assert!(gline("user@host.example", HOUR).is_empty());
}

#[test]
fn address_blocks_need_forcegline() {
    assert_eq!(
        gline("*@10.1.2.0/24", HOUR),
        refused("Please use FORCEGLINE to gline that host")
    );
    assert!(force_fu("*@10.1.2.0/24", HOUR).is_empty());
    // A whole address written as a block is no wider than the address.
    assert!(gline("*@10.1.2.3/32", HOUR).is_empty());
    assert!(gline("*@2001:db8:1:2::/64", HOUR).is_empty());
    for m in ["*@2001:db8:1::/48", "*@2001:db8:1:*", "*@2001:db8:1:2::/63"] {
        assert_eq!(
            gline(m, HOUR),
            refused("Please use FORCEGLINE to gline that host"),
            "{m}"
        );
        assert!(force_fu(m, HOUR).is_empty(), "{m}");
    }
}

#[test]
fn hosts_that_cover_everyone_are_refused() {
    for m in ["*@*", "*@*.*", "*@?.*.*"] {
        assert_eq!(gline(m, HOUR), refused(TOO_WIDE), "{m}");
        assert_eq!(force_fu(m, HOUR), refused(TOO_WIDE), "{m}");
    }
}

#[test]
fn ipv4_masks_wider_than_a_24_are_too_wide() {
    for m in [
        "*@10.1.2.0/23",
        "*@10.1.0.0/16",
        "*@10.0.0.0/8",
        "*@10.1.*",
        "*@10.1.*.*",
        "*@10.*",
        "*@0.0.0.0/0",
    ] {
        assert_eq!(gline(m, HOUR), refused(TOO_WIDE), "{m}");
        assert_eq!(force_fu(m, HOUR), refused(TOO_WIDE), "{m}");
    }
    assert!(force_fu("*@10.1.2.0/24", HOUR).is_empty());
    assert!(gline("*@10.1.2.*", HOUR).is_empty());
}

#[test]
fn ipv6_masks_wider_than_a_48_are_too_wide() {
    for m in ["*@2001:db8::/47", "*@2001:db8:*", "*@2001:*"] {
        assert_eq!(gline(m, HOUR), refused(TOO_WIDE), "{m}");
        assert_eq!(force_fu(m, HOUR), refused(TOO_WIDE), "{m}");
    }
    // Shorter than /32 and written without `*`, the length is wrong too.
    for m in ["*@2001:db8::/31", "*@::/0", "*@2000::/8"] {
        assert_eq!(gline(m, HOUR), [TOO_WIDE, BAD_CIDR_LEN, FIX_ALL], "{m}");
    }
    assert!(force_fu("*@2001:db8:1::/48", HOUR).is_empty());
}

#[test]
fn a_host_with_a_colon_that_is_no_ipv6_mask_is_illegal() {
    for m in [
        "*@foo:bar",
        "*@2001::db8::1",
        "*@2001::*",
        "*@1:2:3:4:5:6:7:8:9",
    ] {
        assert_eq!(gline(m, HOUR), refused(BAD_HOST), "{m}");
    }
}

#[test]
fn ipv6_blocks_holding_the_ipv4_range_are_as_wide_as_their_ipv4_part() {
    for m in [
        "*@::/32",
        "*@::/48",
        "*@::/64",
        "*@::/80",
        "*@::/95",
        "*@::ffff:0:0/80",
        "*@::ffff:0:0/95",
        "*@::10.0.0.0/104",
        "*@::10.1.0.0/112",
        "*@::ffff:10.1.0.0/112",
        "*@::10.1.2.0/119",
    ] {
        assert!(gline(m, HOUR).contains(&TOO_WIDE.to_owned()), "{m}");
        assert!(force_fu(m, HOUR).contains(&TOO_WIDE.to_owned()), "{m}");
    }
    // Covering an IPv4 /24 through the IPv4-compatible range needs FORCEGLINE, as the IPv4 /24 does.
    // (`::a01:200` is `::10.1.2.0` written canonically.)
    assert_eq!(
        gline("*@::a01:200/120", HOUR),
        refused("Please use FORCEGLINE to gline that host")
    );
    assert!(force_fu("*@::a01:200/120", HOUR).is_empty());
    assert!(gline("*@::a01:203/128", HOUR).is_empty());
    assert!(gline("*@::ffff:10.1.2.3", HOUR).is_empty());
}

#[test]
fn blocks_must_be_written_canonically() {
    let unwanted = |host: &str, suggestion: &str| {
        format!("Unwanted cidr format: {host}  -  Suggestion: {suggestion}")
    };
    assert_eq!(
        force_fu("*@10.1.2.3/24", HOUR),
        [unwanted("10.1.2.3/24", "10.1.2.0/24"), FIX_ALL.to_owned()]
    );
    // GLINE names the FORCEGLINE problem and the format both.
    assert_eq!(
        gline("*@10.1.2.3/24", HOUR),
        [
            "Please use FORCEGLINE to gline that host".to_owned(),
            unwanted("10.1.2.3/24", "10.1.2.0/24"),
            FIX_ALL.to_owned()
        ]
    );
    assert_eq!(
        force_fu("*@2001:DB8:1::/48", HOUR),
        [
            unwanted("2001:DB8:1::/48", "2001:db8:1::/48"),
            FIX_ALL.to_owned()
        ]
    );
    assert_eq!(
        sgline_refusal(&mask("spam@10.1.2.3/24")),
        [unwanted("10.1.2.3/24", "10.1.2.0/24"), FIX_ALL.to_owned()]
    );
    assert_eq!(
        unwanted_cidr("10.1.2.3/24"),
        Some(("10.1.2.3/24".to_owned(), "10.1.2.0/24".to_owned()))
    );
    assert_eq!(unwanted_cidr("10.1.2.0/24"), None);
    assert_eq!(unwanted_cidr("10.1.2.3"), None);
    assert_eq!(unwanted_cidr("host/24"), None);
    // An IPv4-mapped block is an IPv4 block, written as one.
    assert_eq!(
        unwanted_cidr("::ffff:10.1.2.0/120"),
        Some(("::ffff:10.1.2.0/120".to_owned(), "10.1.2.0/24".to_owned()))
    );
}

#[test]
fn mask_hits_names_services_and_irc_operators() {
    let state = StateBuilder::new()
        .user(1, "plain", "p", "p.example", "10.1.0.1")
        .user(2, "ChanServ", "cs", "services.example", "10.1.0.2")
        .umodes(2, "+k")
        .user(3, "oper", "o", "o.example", "10.1.0.3")
        .oper(3, "opers")
        .build();
    let net = NetQuery::new(std::sync::Arc::new(state));
    let at = |m: &str| mask_hits(&net, &mask(m));
    assert_eq!(
        at("*@10.1.0.1"),
        Hits {
            count: 1,
            service: false,
            oper: false
        }
    );
    assert!(at("*@services.example").service);
    assert!(at("cs@10.1.0.2").service);
    assert!(!at("*@services.example").oper);
    assert!(at("*@o.example").oper);
    assert!(at("o@10.1.0.3").oper);
    let all = at("*@10.1.0.*");
    assert_eq!((all.count, all.service, all.oper), (3, true, true));
    assert_eq!(at("*@nowhere.example"), Hits::default());
}

#[test]
fn bad_hosts_are_refused() {
    assert_eq!(gline("*@.example", HOUR), refused(BAD_HOST));
    assert_eq!(gline("*@host/24", HOUR), refused(BAD_HOST));
    assert_eq!(gline("*@10.1.2.3/33", HOUR), refused(BAD_HOST));
}

#[test]
fn several_hard_problems_are_all_named() {
    assert_eq!(
        gline("*@10.0.0.0/8", 101 * DAY),
        [
            TOO_WIDE,
            "Glining for more than 8640000 seconds is not allowed.",
            FIX_ALL
        ]
    );
}

#[test]
fn more_than_255_users_need_forcegline() {
    let at = |n| {
        refusal(gline_refusal(
            &check_gline(&mask("*@host.example"), HOUR, n),
            no_oper_ip,
        ))
    };
    assert!(at(255).is_empty());
    assert_eq!(
        at(256),
        refused("This gline would affect more than 255 users, please use FORCEGLINE")
    );
}

#[test]
fn a_current_irc_operator_needs_forcegline() {
    let mut c = check("*@10.1.2.3", HOUR);
    c.oper_online = true;
    assert_eq!(refusal(gline_refusal(&c, no_oper_ip)), refused(OPER_IP));
    assert_eq!(forcegline_refusal(&c, false, false, no_oper_ip), Ok(vec![]));
}

#[test]
fn an_oper_address_is_glined_when_sent_again() {
    let mut c = check("*@10.1.2.3", HOUR);
    c.oper_ip = true;
    let stop = || OperIpStep::Stop(oper_ip_stop("op!o@o.example"));
    let forced = || OperIpStep::Forced(OPER_IP_FORCED.to_owned());
    assert_eq!(
        oper_ip_stop("op!o@o.example"),
        "There is someone who previously opered from that host (op!o@o.example). Send the gline again to force."
    );
    assert_eq!(
        OPER_IP_FORCED,
        "There is someone who previously opered from that host. G-line sent (forced)"
    );
    assert_eq!(
        gline_refusal(&c, stop),
        Err(refused(&oper_ip_stop("op!o@o.example")))
    );
    assert_eq!(
        gline_refusal(&c, forced),
        Ok(vec![OPER_IP_FORCED.to_owned()])
    );
    assert_eq!(
        forcegline_refusal(&c, false, false, stop),
        Err(refused(&oper_ip_stop("op!o@o.example")))
    );
    assert_eq!(
        forcegline_refusal(&c, false, false, forced),
        Ok(vec![OPER_IP_FORCED.to_owned()])
    );
    // The step is not taken while something else stops the G-line.
    let mut wide = check("*@10.1.*", HOUR);
    wide.oper_ip = true;
    assert_eq!(refusal(gline_refusal(&wide, no_oper_ip)), refused(TOO_WIDE));
    let mut long = check("*@10.1.2.3", 4 * DAY);
    long.oper_ip = true;
    assert_eq!(
        refusal(gline_refusal(&long, no_oper_ip)),
        refused("Please use FORCEGLINE to gline for that amount of time")
    );
}

#[test]
fn forcegline_limits() {
    let force = |secs, n, fu, smt| {
        forcegline_refusal(
            &check_gline(&mask("*@host.example"), secs, n),
            fu,
            smt,
            no_oper_ip,
        )
        .err()
        .unwrap_or_default()
    };
    // What GLINE takes is sent to GLINE.
    assert_eq!(
        force(HOUR, 1, false, false),
        ["Please use the GLINE command to set that gline"]
    );
    assert!(force(14 * DAY, 1, false, false).is_empty());
    assert_eq!(
        force(14 * DAY + 1, 1, false, false),
        refused("Sorry, you can't set a gline for more than 1209600 seconds")
    );
    assert_eq!(
        force(14 * DAY + 1, 1, false, true),
        refused("This gline is for more than 1209600 seconds, please use the -fu flag")
    );
    assert!(force(100 * DAY, 1, true, true).is_empty());
    assert_eq!(
        force(100 * DAY + 1, 1, true, true),
        refused("Glining for more than 8640000 seconds is not allowed")
    );
    assert_eq!(
        force(HOUR, 256, false, false),
        refused("Sorry, you can't set a gline which affects more than 255 users")
    );
    assert_eq!(
        force(HOUR, 256, false, true),
        refused("This gline affects more than 255 users, please use the -fu flag")
    );
    assert!(force(HOUR, 256, true, true).is_empty());
    // A wildcard host for long is FORCEGLINE's to set.
    let c = check("*@*.example", 3 * DAY);
    assert_eq!(forcegline_refusal(&c, false, false, no_oper_ip), Ok(vec![]));
}

#[test]
fn sgline_checks_only_the_host() {
    // An ident makes any host fine.
    assert!(sgline_refusal(&mask("spambot@*")).is_empty());
    assert!(sgline_refusal(&mask("spambot@0.0.0.0/4")).is_empty());
    assert_eq!(sgline_refusal(&mask("*@*")), refused(TOO_WIDE));
    assert_eq!(sgline_refusal(&mask("*@*.*")), refused(TOO_WIDE));
    assert_eq!(sgline_refusal(&mask("*@.example")), refused(BAD_HOST));
    assert_eq!(sgline_refusal(&mask("*@host/8")), refused(BAD_HOST));
    assert_eq!(sgline_refusal(&mask("*@foo:bar")), refused(BAD_HOST));
    assert!(sgline_refusal(&mask("*@*.example")).is_empty());
}

#[test]
fn sgline_goes_down_to_an_ipv4_8_and_an_ipv6_16() {
    for ok in [
        "*@10.0.0.0/8",
        "*@10.*",
        "*@10.1.0.0/16",
        "*@2001::/16",
        "*@2001:*",
        "*@::a00:0/104",
    ] {
        assert!(sgline_refusal(&mask(ok)).is_empty(), "{ok}");
    }
    for wide in ["*@10.0.0.0/7", "*@0.0.0.0/0", "*@::a00:0/103"] {
        assert_eq!(sgline_refusal(&mask(wide)), refused(BAD_CIDR_LEN), "{wide}");
    }
    for wide in ["*@2000::/15", "*@::/0", "*@::/8"] {
        assert_eq!(
            sgline_refusal(&mask(wide)),
            [TOO_WIDE, BAD_CIDR_LEN, FIX_ALL],
            "{wide}"
        );
    }
    // Blocks holding the IPv4-mapped range count as the IPv4 block they cover.
    for wide in ["*@::/32", "*@::/64", "*@::/80", "*@::/95"] {
        assert_eq!(sgline_refusal(&mask(wide)), refused(BAD_CIDR_LEN), "{wide}");
    }
}

#[test]
fn realname_masks() {
    assert_eq!(realname_mask("spam*bot").unwrap(), "$Rspam*bot");
    assert_eq!(realname_mask("$Rspam*bot").unwrap(), "$Rspam*bot");
    for bad in ["*", "$R*?", "$R$*", "$R"] {
        assert_eq!(
            realname_mask(bad),
            Err(
                "You must specify at least one character other than *?$ as the realname!"
                    .to_owned()
            ),
            "{bad}"
        );
    }
    assert_eq!(
        realname_mask("a/b"),
        Err("You can't use a '/' in a realname gline, consider switching it to a '?'".to_owned())
    );
}

#[test]
fn nicks_resolve_to_ident_at_address() {
    let state = StateBuilder::new()
        .user(1, "Alice", "alice", "a.example", "10.0.0.1")
        .user(2, "bob", "~bob", "b.example", "10.0.0.2")
        .user(3, "carol", "carol", "c.example", "2001:db8:1:2:3:4:5:6")
        .user(4, "dave", "dave", "d.example", "::ffff:10.0.0.4")
        .build();
    assert_eq!(
        nick_mask(&state, "alice").as_deref(),
        Some("alice@10.0.0.1")
    );
    assert_eq!(nick_mask(&state, "BOB").as_deref(), Some("~*@10.0.0.2"));
    assert_eq!(
        nick_mask(&state, "carol").as_deref(),
        Some("carol@2001:db8:1:2::/64")
    );
    assert_eq!(nick_mask(&state, "dave").as_deref(), Some("dave@10.0.0.4"));
    assert_eq!(nick_mask(&state, "nobody"), None);
}

#[test]
fn oper_ips_are_kept_for_seven_days() {
    let week = i64::try_from(OPER_IP_KEEP.as_millis()).unwrap();
    let mut ips = OperIps::new();
    ips.record(ip("10.0.0.1"), 1000);
    assert!(ips.contains(ip("10.0.0.1"), 1000));
    assert!(ips.contains(ip("::ffff:10.0.0.1"), 1000));
    assert!(!ips.contains(ip("10.0.0.2"), 1000));
    assert!(ips.contains(ip("10.0.0.1"), 1000 + week - 1));
    assert!(!ips.contains(ip("10.0.0.1"), 1000 + week));
    // Recording again renews; a stale address is pruned on the next record.
    ips.record(ip("10.0.0.2"), 2000);
    ips.record(ip("10.0.0.3"), 2000 + week);
    assert!(!ips.seen.contains_key(&ip("10.0.0.1")));
    assert!(!ips.seen.contains_key(&ip("10.0.0.2")));
    assert!(ips.contains(ip("10.0.0.3"), 2000 + week));
}

#[test]
fn oper_ips_record_the_irc_operators_of_a_state() {
    let state = StateBuilder::new()
        .user(1, "alice", "a", "a.example", "10.0.0.1")
        .oper(1, "opers")
        .user(2, "bob", "b", "b.example", "10.0.0.2")
        .user(3, "carol", "c", "c.example", "")
        .oper(3, "opers")
        .build();
    let mut ips = OperIps::new();
    ips.record_opers(&state, 0);
    assert_eq!(
        ips.seen.keys().copied().collect::<Vec<_>>(),
        [ip("10.0.0.1")]
    );
    let mut ips = OperIps::new();
    ips.record_user(&state, SessionId(2), 0);
    ips.record_user(&state, SessionId(9), 0);
    assert!(ips.seen.is_empty());
    ips.record_user(&state, SessionId(1), 0);
    assert!(ips.contains(ip("10.0.0.1"), 0));
}

#[test]
fn lengths_past_100_days_are_too_long() {
    assert_eq!(too_long(100 * DAY), None);
    assert_eq!(
        too_long(100 * DAY + 1).as_deref(),
        Some("Glining for more than 8640000 seconds is not allowed")
    );
}

#[test]
fn oper_ips_name_the_operator_last_seen() {
    let mut ips = OperIps::new();
    ips.record_as(ip("10.1.2.3"), "one!o@one.example", 0);
    ips.record_as(ip("10.1.2.4"), "two!t@two.example", 5);
    assert_eq!(ips.nuh_for_host("10.1.2.3", 10), Some("one!o@one.example"));
    assert_eq!(ips.nuh_for_host("10.1.2.*", 10), Some("two!t@two.example"));
    assert_eq!(ips.nuh_for_host("10.9.9.9", 10), None);
    ips.record_as(ip("10.1.2.3"), "three!t@three.example", 20);
    assert_eq!(
        ips.nuh_for_host("10.1.2.0/24", 30),
        Some("three!t@three.example")
    );
    ips.record(ip("10.1.2.5"), 40);
    assert_eq!(ips.nuh_for_host("10.1.2.5", 40), Some("unknown"));
    let state = StateBuilder::new()
        .user(1, "alice", "a", "a.example", "10.0.0.1")
        .oper(1, "opers")
        .build();
    ips.record_opers(&state, 50);
    assert_eq!(ips.nuh_for_host("10.0.0.1", 50), Some("alice!a@a.example"));
}

#[test]
fn oper_ips_match_hosts() {
    let mut ips = OperIps::new();
    ips.record(ip("10.1.2.3"), 0);
    assert!(ips.matches_host("10.1.2.3", 0));
    assert!(ips.matches_host("10.1.2.*", 0));
    assert!(ips.matches_host("10.1.0.0/16", 0));
    assert!(!ips.matches_host("10.2.0.0/16", 0));
    assert!(!ips.matches_host("host.example", 0));
    let week = i64::try_from(OPER_IP_KEEP.as_millis()).unwrap();
    assert!(!ips.matches_host("10.1.2.3", week));
}

#[test]
fn reasons_and_tracking_ids() {
    assert_eq!(reason_text(" spam  | seen on #help"), "spam");
    assert_eq!(reason_text("spam"), "spam");
    assert_eq!(sent_reason(3, "spam"), "[3] spam");
    assert_eq!(reason_with_id("spam", "U1-2"), "spam - ID: U1-2");
    let a = tracking_id(1_700_000_000);
    let b = tracking_id(1_700_000_000);
    assert!(a.starts_with("U1700000000-"), "{a}");
    assert_ne!(a, b);
    let seq = |id: &str| id.rsplit('-').next().unwrap().parse::<u64>().unwrap();
    assert!(seq(&b) > seq(&a));
    // The sequence starts from the time of the first id, not from zero.
    assert!(seq(&a) > 1_700_000_000_000, "{a}");
}

#[test]
fn default_duration_is_the_config_default() {
    let config = Config::parse(
            &toml::from_str(
                "nick = \"u\"\nident = \"u\"\nhost = \"u.example\"\nrealname = \"r\"\nchannels = [\"#o\"]\n\
                 msgchan = \"#o\"\ndatabase = \"db\"\ndefault_gline = \"2h\"",
            )
            .unwrap(),
        )
        .unwrap();
    assert_eq!(default_duration(&config), Duration::from_secs(7200));
}

#[test]
fn the_tracking_id_is_kept_whole_and_the_reason_cut_to_fit() {
    let id = "U1700000000-1700000000123";
    let suffix = format!(" - ID: {id}");
    let long = "x".repeat(MAX_REASON_LEN);
    let sent = reason_with_id(&long, id);
    assert_eq!(sent.chars().count(), MAX_REASON_LEN);
    assert!(sent.ends_with(&suffix), "{sent}");
    let room = MAX_REASON_LEN - suffix.len();
    assert_eq!(sent, format!("{}{suffix}", "x".repeat(room)));
    // Characters, not bytes, are counted and cut.
    let wide = "\u{e9}".repeat(MAX_REASON_LEN);
    let sent = reason_with_id(&wide, id);
    assert_eq!(sent.chars().count(), MAX_REASON_LEN);
    assert!(sent.ends_with(&suffix));
}

#[test]
fn built_glines_carry_their_tracking_id_in_the_reason() {
    let order = |user_count| GlineOrder {
        mask: "*@10.1.2.3".to_owned(),
        secs: 3600,
        permanent: false,
        reason: "spam".to_owned(),
        user_count,
        set_by: "alice!a@a.example".to_owned(),
    };
    let now = 1_700_000_000_000;
    let (action, row) = build_gline(order(Some(4)), now).unwrap();
    assert_eq!(row.reason, format!("[4] spam - ID: {}", row.tracking_id));
    assert!(
        row.tracking_id.starts_with("U1700000000-"),
        "{}",
        row.tracking_id
    );
    let rustworld_mesh::Action::Gline {
        reason, expire_ms, ..
    } = action
    else {
        panic!("not a G-line");
    };
    assert_eq!(reason, row.reason);
    assert_eq!(expire_ms, 1_700_003_600_000);
    // A channel G-line's reason has no user count.
    let (_, row) = build_gline(order(None), now).unwrap();
    assert_eq!(row.reason, format!("spam - ID: {}", row.tracking_id));
    // The reason with its count must fit before the id is added.
    let mut too_long = order(Some(10));
    too_long.reason = "x".repeat(MAX_REASON_LEN - 4);
    assert!(build_gline(too_long, now).is_err());
    let mut fits = order(Some(10));
    fits.reason = "x".repeat(MAX_REASON_LEN - 5);
    let (_, row) = build_gline(fits, now).unwrap();
    assert_eq!(row.reason.chars().count(), MAX_REASON_LEN);
    assert!(row.reason.starts_with("[10] xxx"));
}
