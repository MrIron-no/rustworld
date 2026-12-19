//! GNUWorld's conditions on a flooded window, one by one, and the console lines.

use std::time::Duration;

use rustworld_mesh::SessionId;
use rustworld_mesh::testkit::StateBuilder;
use tokio::time::Instant;

use super::super::decide::{Grace, listed, ok_to_gline, per_ip_glines, window_report};
use super::super::join::{IpJoins, JoinWindow};
use super::super::per_ip::IpTracker;
use super::{config, flood_net, ip};
use crate::config::Config;

/// The thresholds of these tests: cutoff 3, `jc_min_join_to_gline` 2, `jc_min_join_to_gline_jonly` 3,
/// `jc_min_jf_size_to_gline` 10, `jc_min_jf_jonly_size_to_gline` 15, G-lines on in the config.
fn cfg() -> Config {
    config(
        "jc_cutoff = 3 jc_min_join_to_gline = 2 jc_min_join_to_gline_jonly = 3 jc_min_jf_size_to_gline = 10 \
         jc_min_jf_jonly_size_to_gline = 15 jc_gline_enable = true",
    )
}

/// No link, no split: the grace is over.
fn open() -> Grace {
    Grace {
        now: Instant::now(),
        last_burst: None,
        last_split: None,
        period: Duration::from_secs(6),
    }
}

fn window(joins: u32, parts: u32) -> JoinWindow {
    let mut w = JoinWindow::new("#Flood");
    w.joins = joins;
    w.parts = parts;
    w.flooded = joins >= 3;
    w
}

fn entry(joins: u32, parts: u32) -> IpJoins {
    IpJoins {
        ip: std::net::IpAddr::from([192, 0, 2, 1]),
        joins,
        parts,
        seen_oper: false,
        seen_logged_in: false,
        sessions: Vec::new(),
    }
}

#[test]
fn an_ip_is_listed_by_joins_and_parts_or_by_joins_alone_in_a_big_flood() {
    let c = cfg();
    let w = window(14, 0);
    assert!(listed(&c, &w, &entry(2, 2)));
    assert!(!listed(&c, &w, &entry(2, 1)));
    assert!(!listed(&c, &w, &entry(1, 5)));
    // Joins alone: jc_min_join_to_gline_jonly joins in a flood of jc_min_jf_jonly_size_to_gline.
    assert!(!listed(&c, &w, &entry(3, 0)), "the flood is too small");
    assert!(listed(&c, &window(15, 0), &entry(3, 0)));
    assert!(!listed(&c, &window(15, 0), &entry(2, 0)));
}

#[test]
fn ok_to_gline_needs_every_condition() {
    let c = cfg();
    let g = open();
    // Through the parts: more than jc_min_jf_size_to_gline joins and parts.
    assert!(ok_to_gline(&c, true, &g, &window(11, 11), &entry(1, 0)));
    assert!(
        !ok_to_gline(&c, true, &g, &window(10, 11), &entry(1, 0)),
        "joins must exceed"
    );
    assert!(
        !ok_to_gline(&c, true, &g, &window(11, 10), &entry(1, 0)),
        "parts must exceed"
    );
    // Through the joins alone.
    assert!(ok_to_gline(&c, true, &g, &window(15, 0), &entry(3, 0)));
    assert!(!ok_to_gline(&c, true, &g, &window(14, 0), &entry(3, 0)));
    assert!(!ok_to_gline(&c, true, &g, &window(15, 0), &entry(2, 0)));
    // G-lines off.
    assert!(!ok_to_gline(&c, false, &g, &window(11, 11), &entry(1, 0)));
    // Half the grace since the last link, and since the last split.
    let t = g.now;
    let mut burst = g;
    burst.last_burst = Some(t - Duration::from_millis(2999));
    assert!(!ok_to_gline(
        &c,
        true,
        &burst,
        &window(11, 11),
        &entry(1, 0)
    ));
    burst.last_burst = Some(t - Duration::from_secs(3));
    assert!(ok_to_gline(&c, true, &burst, &window(11, 11), &entry(1, 0)));
    let mut split = g;
    split.last_split = Some(t - Duration::from_millis(2999));
    assert!(!ok_to_gline(
        &c,
        true,
        &split,
        &window(11, 11),
        &entry(1, 0)
    ));
    split.last_split = Some(t - Duration::from_secs(3));
    assert!(ok_to_gline(&c, true, &split, &window(11, 11), &entry(1, 0)));
}

#[test]
fn a_window_below_the_cutoff_is_not_reported() {
    let net = StateBuilder::new().build();
    assert!(window_report(&cfg(), true, &open(), &window(2, 0), &net).is_none());
}

/// G-lined IPs, excluded IPs (`O`, `L`, `OL`) and IPs not listed; the nicks are those still on the IP.
#[test]
fn the_report_lists_glines_and_exclusions() {
    let net = flood_net(20, |n| format!("10.0.0.{n}"))
        .oper(4, "opers")
        .account(5, "acct", 5, 0)
        .user(2, "u2", "id", "h.example", "10.9.9.9")
        .user(3, "u3", "id", "h.example", "10.0.0.1")
        .build();
    let mut w = window(11, 11);
    let mut add = |ip: &str, joins, parts, sessions: &[u128], oper, logged_in| {
        w.by_ip.insert(
            ip.to_owned(),
            IpJoins {
                ip: ip.parse().unwrap(),
                joins,
                parts,
                seen_oper: oper,
                seen_logged_in: logged_in,
                sessions: sessions.iter().map(|s| SessionId(*s)).collect(),
            },
        );
    };
    // Session 2 moved to another IP and 99 is gone: only u1 and u3 are named.
    add("10.0.0.1", 3, 2, &[1, 2, 3, 99], false, false);
    add("10.0.0.4", 2, 2, &[4], true, false);
    add("10.0.0.5", 2, 2, &[5], false, true);
    add("10.0.0.6", 2, 2, &[6], true, true);
    add("10.0.0.7", 1, 1, &[7], false, false);
    let r = window_report(&cfg(), true, &open(), &w, &net).unwrap();
    assert_eq!(
        r.lines,
        [
            "Join flood over in #Flood. Total joins: 11. Total parts: 11. Total size: 20",
            "Glining the following clients from #Flood:  10.0.0.1[3]<u1,u3>",
            "Excluding the following clients from #Flood: 10.0.0.4[O],10.0.0.5[L],10.0.0.6[OL],",
            "Glining 2 floodbots from 1 different ips",
        ]
    );
    assert_eq!(r.glines, [ip("10.0.0.1")]);
    // G-lines off: the same IPs are what GNUWorld was "suppose to" G-line, and nothing is.
    let r = window_report(&cfg(), false, &open(), &w, &net).unwrap();
    assert_eq!(
        r.lines[1],
        "Suppose to gline the following clients from #Flood:  10.0.0.1[3]<u1,u3>"
    );
    assert_eq!(r.lines[3], "Glining 0 floodbots from 0 different ips");
    assert!(r.glines.is_empty());
}

/// The closing line comes even with nothing listed; a channel gone has size 0.
#[test]
fn every_flooded_window_gets_its_closing_line() {
    let net = StateBuilder::new().build();
    let r = window_report(&cfg(), true, &open(), &window(3, 0), &net).unwrap();
    assert_eq!(
        r.lines,
        [
            "Join flood over in #Flood. Total joins: 3. Total parts: 0. Total size: 0",
            "Glining 0 floodbots from 0 different ips",
        ]
    );
}

/// Lists are flushed once they pass 400 characters, the flushed line saying what the IP at hand gets.
#[test]
fn long_lists_are_flushed_at_400_characters() {
    let net = StateBuilder::new().build();
    let mut w = window(11, 11);
    for i in 0..40 {
        w.by_ip.insert(format!("10.0.{i}.1"), entry(2, 2));
        let mut ex = entry(2, 2);
        ex.seen_oper = true;
        w.by_ip.insert(format!("10.1.{i}.1"), ex);
    }
    let r = window_report(&cfg(), true, &open(), &w, &net).unwrap();
    let glining: Vec<&String> = r
        .lines
        .iter()
        .filter(|l| l.starts_with("Glining the following"))
        .collect();
    let excluding: Vec<&String> = r
        .lines
        .iter()
        .filter(|l| l.starts_with("Excluding"))
        .collect();
    assert_eq!(glining.len(), 2);
    assert_eq!(excluding.len(), 2);
    let prefix = "Glining the following clients from #Flood: ".len();
    // GNUWorld's test leaves room for the separating space.
    assert!(glining.iter().all(|l| l.len() - prefix <= 401));
    // Every IP appears once.
    let listed: usize = glining.iter().map(|l| l.matches("[2]<>").count()).sum();
    assert_eq!(listed, 40);
    assert_eq!(r.glines.len(), 40);
}

#[test]
fn the_trackers_ips_are_glined_once_each_unless_queued() {
    let t0 = Instant::now();
    let mut t = IpTracker::new();
    let window = Duration::from_secs(60);
    for (addr, chan, nick) in [
        ("10.0.0.1", "#a", "x"),
        ("10.0.0.1", "#b", "y"),
        ("10.0.0.2", "#a", "z"),
    ] {
        t.add(ip(addr), chan, nick, t0, window, 1);
    }
    let pending = t.take_pending();
    assert_eq!(pending.len(), 3);
    let r = per_ip_glines(&pending, &t, |_| false);
    assert_eq!(
        r.lines,
        [
            "Glining the following clients: 10.0.0.1[2]<x,y>(#a,#b) 10.0.0.2[1]<z>(#a)",
            "Glining 2 different ips for multiple joins during join floods",
        ]
    );
    assert_eq!(r.glines, [ip("10.0.0.1"), ip("10.0.0.2")]);
    let r = per_ip_glines(&pending, &t, |a| a == ip("10.0.0.1"));
    assert_eq!(r.glines, [ip("10.0.0.2")]);
    let r = per_ip_glines(&pending, &t, |_| true);
    assert!(r.lines.is_empty() && r.glines.is_empty());
}

#[test]
fn the_trackers_list_is_flushed_past_380_characters() {
    let t0 = Instant::now();
    let mut t = IpTracker::new();
    let pending: Vec<_> = (0..30u8)
        .map(|i| {
            let a = ip(&format!("10.0.0.{i}"));
            t.add(a, "#channel", "somenick", t0, Duration::from_secs(60), 1);
            a
        })
        .collect();
    let r = per_ip_glines(&pending, &t, |_| false);
    assert!(r.lines.len() > 2);
    assert!(
        r.lines[..r.lines.len() - 1]
            .iter()
            .all(|l| l.starts_with("Glining the following clients: "))
    );
    assert_eq!(
        r.lines.last().unwrap(),
        "Glining 30 different ips for multiple joins during join floods"
    );
}
