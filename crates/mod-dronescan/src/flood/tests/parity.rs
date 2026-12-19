//! GNUWorld's keys and orders in the flood state: the IP text of `xIP::GetNumericIP`, IPv6 floods, the window order
//! of `noCaseCompare`, and the half grace in whole seconds.

use std::time::Duration;

use rustworld_mesh::SessionId;
use rustworld_mesh::testkit::StateBuilder;
use tokio::time::Instant;

use super::super::decide::{Grace, window_report};
use super::super::join::{numeric_ip, window_key};
use super::{config, floods, ip, join_all};
use crate::console::ConsoleLevel;

/// ircu's `ircd_ntoa_r` (GNUWorld's `include/Numeric.h` 600-668): dotted quads for IPv4, also mapped or compatible;
/// one run of zero groups folded, never the first group, with ircu's unreset counter.
#[test]
fn ips_print_as_gnuworlds_get_numeric_ip() {
    for (text, shown) in [
        ("10.0.0.1", "10.0.0.1"),
        ("::ffff:10.0.0.1", "10.0.0.1"),
        ("::10.0.0.1", "10.0.0.1"),
        ("2001:db8::1", "2001:db8::1"),
        ("2001:DB8:0:0:1:0:0:1", "2001:db8::1:0:0:1"),
        ("2001:db8::", "2001:db8::"),
        ("::2", "0::2"),
        ("::", "0::"),
        ("1:2:3:4:5:6:7:8", "1:2:3:4:5:6:7:8"),
        // The run counter is not reset by a shorter run: GNUWorld prints this one wrongly, and so it is kept.
        ("1:0:2:0:3:0:0:4", "1:0:2:0::4"),
    ] {
        assert_eq!(numeric_ip(ip(text)), shown, "{text}");
    }
}

/// `#Flood` with 12 IPv6 users: odd ones on `2001:db8::a`, even ones on `::2` (shown `0::2`).
fn v6_net() -> rustworld_mesh::State {
    let mut b = StateBuilder::new().channel("#Flood");
    for n in 1..=12u128 {
        let addr = if n % 2 == 1 { "2001:db8::a" } else { "::2" };
        b = b
            .user(n, &format!("u{n}"), "id", "h.example", addr)
            .member("#Flood", n, false, false);
    }
    b.build()
}

/// A join flood from IPv6 users is grouped, listed and G-lined by IP, with GNUWorld's text for the IPs and in its
/// order (the `std::map<string>` of `jfChannel`).
#[test]
fn an_ipv6_join_flood_is_listed_and_glined_by_ip() {
    let cfg = config(
        "jc_cutoff = 3 jc_gline_enable = true jc_min_jf_size_to_gline = 2 jc_min_join_to_gline = 1 \
         jc_min_joins_per_ip_to_gline = 100",
    );
    let net = v6_net();
    let now = Instant::now();
    let mut f = floods(&cfg, now);
    f.gline_enable = true;
    join_all(&mut f, &cfg, &net, 1..=6, now);
    for s in 1..=6 {
        f.on_part(&net, "#flood", SessionId(s));
    }
    let w = &f.windows["#flood"];
    let keys: Vec<&str> = w.by_ip.keys().map(String::as_str).collect();
    assert_eq!(keys, ["0::2", "2001:db8::a"]);
    let grace = Grace {
        now,
        last_burst: None,
        last_split: None,
        period: Duration::from_secs(6),
    };
    let report = window_report(&cfg, true, &grace, w, &net).unwrap();
    assert_eq!(
        report.lines,
        [
            "Join flood over in #Flood. Total joins: 6. Total parts: 6. Total size: 12",
            "Glining the following clients from #Flood:  0::2[3]<u2,u4,u6> 2001:db8::a[3]<u1,u3,u5>",
            "Glining 6 floodbots from 2 different ips",
        ]
    );
    assert_eq!(report.glines, [ip("::2"), ip("2001:db8::a")]);
    let processed = f.process_joins(&cfg, &net, now);
    assert_eq!(processed.queued, 2);
    let masks: Vec<String> = std::iter::from_fn(|| f.queue.next(now).0.map(|g| g.mask())).collect();
    assert_eq!(masks, ["*@::2", "*@2001:db8::a"]);
}

/// Join windows and nick counts are ordered as GNUWorld's `noCaseCompare` (`strcasecmp`) orders `jcChanMap` and
/// `ncChanMap`: ASCII case folded, so `#[x]` comes before `#b` (RFC 1459 folding would put `#{x}` after it).
#[test]
fn windows_are_in_strcasecmp_order() {
    assert_eq!(window_key("#[X]"), "#[x]");
    let cfg = config("jc_cutoff = 1 nc_cutoff = 1");
    let mut b = StateBuilder::new().channel("#B").channel("#[x]");
    for n in 1..=12u128 {
        b = b
            .user(n, &format!("u{n}"), "id", "h.example", "10.0.0.1")
            .member("#B", n, false, false)
            .member("#[x]", n, false, false);
    }
    let net = b.build();
    let now = Instant::now();
    let mut f = floods(&cfg, now);
    for chan in ["#B", "#[x]"] {
        let c = net
            .channels
            .get(&rustworld_util::irc::casefold(chan))
            .unwrap();
        f.on_join(&cfg, &net, c, SessionId(1), now);
    }
    let names: Vec<&str> = f.windows().map(|(_, w)| w.name.as_str()).collect();
    assert_eq!(names, ["#[x]", "#B"]);
    let lines = f.process_joins(&cfg, &net, now).lines;
    let over: Vec<&str> = lines
        .iter()
        .filter(|(l, t)| *l == ConsoleLevel::Warn && t.starts_with("Join flood over in"))
        .map(|(_, t)| t.as_str())
        .collect();
    assert!(
        over[0].contains("#[x]") && over[1].contains("#B"),
        "{over:?}"
    );
    f.on_nick_change(&cfg, 10, &net, SessionId(1), |_| false);
    let lines = f.process_nicks(&cfg, &net);
    assert!(
        lines[0].1.contains("#[x]") && lines[1].1.contains("#B"),
        "{lines:?}"
    );
}

/// Half the grace is GNUWorld's `jcGracePeriodBurstOrSplit / 2` on an unsigned int (dronescan.cc 1266): of 5 s, 2 s.
#[test]
fn half_the_grace_is_in_whole_seconds() {
    let t0 = Instant::now();
    let at = |secs: u64, millis: u64| Grace {
        now: t0 + Duration::from_secs(secs) + Duration::from_millis(millis),
        last_burst: None,
        last_split: Some(t0),
        period: Duration::from_secs(5),
    };
    assert!(!at(1, 999).half_passed());
    assert!(at(2, 0).half_passed());
}
