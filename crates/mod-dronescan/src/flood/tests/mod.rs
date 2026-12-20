//! The flood state as pure functions: join windows, grace periods, the per-IP tracker, the nick counter and the join
//! counter's timer. The decision on a window is in [`decide`], the queue in [`queue`], the wiring in [`wire`].

mod decide;
mod parity;
mod queue;
mod saved;
mod wire;

use std::net::IpAddr;
use std::time::Duration;

use rustworld_mesh::testkit::StateBuilder;
use rustworld_mesh::{SessionId, State};
use tokio::time::Instant;

use super::join::{JoinRecord, JoinWindow, user_ip};
use super::per_ip::IpTracker;
use super::*;

/// The config of `extra`: `key = value` settings with single-word values, separated by spaces or new lines.
pub(super) fn config(extra: &str) -> Config {
    let words: Vec<&str> = extra.split_whitespace().collect();
    let lines: Vec<String> = words.chunks(3).map(|c| c.join(" ")).collect();
    Config::parse(&toml::from_str(&lines.join("\n")).unwrap()).unwrap()
}

pub(super) fn ip(text: &str) -> IpAddr {
    text.parse().unwrap()
}

/// `#flood` with `members` users `u<n>` (sessions 1..=members), user `n` on IP `10.0.<n/10>.<n%10>`... or the IP
/// `ips` gives it.
pub(super) fn flood_net(members: u128, ip_of: impl Fn(u128) -> String) -> StateBuilder {
    let mut b = StateBuilder::new().channel("#Flood");
    for n in 1..=members {
        b = b
            .user(n, &format!("u{n}"), "id", "h.example", &ip_of(n))
            .member("#Flood", n, false, false);
    }
    b
}

/// The channel `#flood` of `net`.
pub(super) fn chan(net: &State) -> &rustworld_mesh::Channel {
    net.channels.get("#flood").unwrap()
}

/// Floods after a link long enough ago for the grace period to be over at `now`.
pub(super) fn floods(config: &Config, now: Instant) -> Floods {
    let mut f = Floods::new(config);
    f.last_burst = Some(now - Duration::from_secs(3600));
    f
}

/// Joins sessions `from..=to` of `net` to `#flood` at `now`; the console lines.
pub(super) fn join_all(
    f: &mut Floods,
    config: &Config,
    net: &State,
    sessions: impl IntoIterator<Item = u128>,
    now: Instant,
) -> Vec<String> {
    sessions
        .into_iter()
        .filter_map(|s| f.on_join(config, net, chan(net), SessionId(s), now))
        .collect()
}

#[test]
fn a_new_window_starts_at_zero() {
    let w = JoinWindow::new("#x");
    assert_eq!((w.joins, w.parts, w.flooded), (0, 0, false));
    assert!(w.joiners.is_empty() && w.by_ip.is_empty());
    let f = Floods::new(&config(""));
    assert!(!f.gline_enable && f.last_burst.is_none() && f.last_split.is_none());
    assert!(Floods::new(&config("jc_gline_enable = true")).gline_enable);
}

#[test]
fn the_ip_is_canonical() {
    let net = StateBuilder::new()
        .user(1, "a", "a", "h", "::ffff:10.0.0.1")
        .user(2, "b", "b", "h", "2001:DB8::1")
        .user(3, "c", "c", "h", "")
        .user(4, "d", "d", "h", "not an ip")
        .build();
    let of = |s| user_ip(&net.users[&SessionId(s)]);
    assert_eq!(of(1), Some(ip("10.0.0.1")));
    assert_eq!(of(2).unwrap().to_string(), "2001:db8::1");
    assert_eq!((of(3), of(4)), (None, None));
}

/// Below `jc_cutoff` the joins are only counted; the join that reaches it floods the channel and replays every join
/// so far into the per-IP table; later joins go there at once.
#[test]
fn the_cutoff_join_floods_the_channel_and_replays_the_joins() {
    let cfg = config("jc_cutoff = 3");
    let net = flood_net(12, |n| format!("10.0.0.{}", n % 2)).build();
    let now = Instant::now();
    let mut f = floods(&cfg, now);
    assert!(join_all(&mut f, &cfg, &net, [1, 2], now).is_empty());
    let w = &f.windows["#flood"];
    assert_eq!((w.joins, w.flooded, w.by_ip.len()), (2, false, 0));
    assert_eq!(
        join_all(&mut f, &cfg, &net, [3], now),
        ["#Flood is being join flooded."]
    );
    let w = &f.windows["#flood"];
    assert!(w.flooded);
    assert_eq!(w.by_ip["10.0.0.1"].joins, 2);
    assert_eq!(w.by_ip["10.0.0.1"].sessions, [SessionId(1), SessionId(3)]);
    assert_eq!(w.by_ip["10.0.0.0"].joins, 1);
    // Later joins: no new line, straight into the table.
    assert!(join_all(&mut f, &cfg, &net, [4, 5, 1], now).is_empty());
    let w = &f.windows["#flood"];
    assert_eq!(w.joins, 6);
    assert_eq!(w.by_ip["10.0.0.1"].joins, 4);
    // A session that joins again counts again but is listed once.
    assert_eq!(
        w.by_ip["10.0.0.1"].sessions,
        [SessionId(1), SessionId(3), SessionId(5)]
    );
    assert_eq!(w.by_ip["10.0.0.0"].joins, 2);
}

/// The replay leaves out the users who are gone (GNUWorld's `findClient` fails, dronescan.cc 1719-1724); joins
/// without an IP count but are grouped nowhere.
#[test]
fn the_replay_skips_the_users_gone_and_ip_less_joins() {
    let cfg = config("jc_cutoff = 3");
    let full = flood_net(12, |n| {
        if n == 2 {
            String::new()
        } else {
            "10.0.0.1".to_owned()
        }
    })
    .build();
    let now = Instant::now();
    let mut f = floods(&cfg, now);
    join_all(&mut f, &cfg, &full, [1, 2], now);
    assert_eq!(f.windows["#flood"].joins, 2);
    let mut later = full.clone();
    later.users.remove(&SessionId(1));
    join_all(&mut f, &cfg, &later, [3], now);
    let w = &f.windows["#flood"];
    assert_eq!(w.joins, 3);
    assert_eq!(w.by_ip.len(), 1);
    assert_eq!(w.by_ip["10.0.0.1"].joins, 1);
    assert_eq!(w.by_ip["10.0.0.1"].sessions, [SessionId(3)]);
}

/// Whether an IRC operator or a logged-in client joined, and from which IP, is read when the join is added to the
/// table, as GNUWorld's `jfChannel::addJoin` reads them (jfChannel.cc 30-50): for the joins before the cutoff, at the
/// replay. Logged in is `MODE_REGISTERED`, an account.
#[test]
fn the_oper_and_logged_in_flags_are_read_when_the_join_is_added() {
    let cfg = config("jc_cutoff = 3");
    let at_arrival = flood_net(12, |n| format!("10.0.0.{n}"))
        .oper(1, "opers")
        .account(2, "acct", 2, 0)
        .build();
    let now = Instant::now();
    let mut f = floods(&cfg, now);
    join_all(&mut f, &cfg, &at_arrival, [1, 2], now);
    // By the cutoff 1 and 2 are neither, 3 and 4 are both, and 2 moved to another IP.
    let at_cutoff = flood_net(12, |n| {
        if n == 2 {
            "10.0.1.2".to_owned()
        } else {
            format!("10.0.0.{n}")
        }
    })
    .oper(3, "opers")
    .account(3, "acct3", 3, 0)
    .oper(4, "opers")
    .account(4, "acct4", 4, 0)
    .build();
    join_all(&mut f, &cfg, &at_cutoff, [3, 4], now);
    let w = &f.windows["#flood"];
    let flags = |ip: &str| (w.by_ip[ip].seen_oper, w.by_ip[ip].seen_logged_in);
    assert_eq!(flags("10.0.0.1"), (false, false));
    assert_eq!(flags("10.0.1.2"), (false, false));
    assert!(!w.by_ip.contains_key("10.0.0.2"));
    assert_eq!(flags("10.0.0.3"), (true, true));
    assert_eq!(flags("10.0.0.4"), (true, true));
    assert_eq!(
        JoinRecord::of(&at_arrival, SessionId(2)).unwrap(),
        JoinRecord {
            session: SessionId(2),
            ip: Some(ip("10.0.0.2")),
            oper: false,
            logged_in: true,
        }
    );
}

/// Parts count only while the channel is join flooded; a part from an IP that did not join gets a record of its own.
#[test]
fn parts_count_while_flooded() {
    let cfg = config("jc_cutoff = 2");
    let net = flood_net(12, |n| format!("10.0.0.{n}")).build();
    let now = Instant::now();
    let mut f = floods(&cfg, now);
    f.on_part(&net, "#flood", SessionId(5));
    assert!(f.windows.is_empty());
    join_all(&mut f, &cfg, &net, [1], now);
    f.on_part(&net, "#FLOOD", SessionId(1));
    assert_eq!(f.windows["#flood"].parts, 0);
    join_all(&mut f, &cfg, &net, [2], now);
    f.on_part(&net, "#FLOOD", SessionId(1));
    f.on_part(&net, "#flood", SessionId(9));
    f.on_part(&net, "#flood", SessionId(500));
    let w = &f.windows["#flood"];
    assert_eq!(w.parts, 3);
    assert_eq!(
        (w.by_ip["10.0.0.1"].joins, w.by_ip["10.0.0.1"].parts),
        (1, 1)
    );
    assert_eq!(
        (w.by_ip["10.0.0.9"].joins, w.by_ip["10.0.0.9"].parts),
        (0, 1)
    );
}

#[test]
fn joins_within_the_grace_after_a_link_are_not_counted() {
    let cfg = config("jc_cutoff = 2 jc_grace_period_burst_or_split = \"6s\"");
    let net = flood_net(12, |n| format!("10.0.0.{n}")).build();
    let t0 = Instant::now();
    let mut f = Floods::new(&cfg);
    // Never linked: no grace.
    join_all(&mut f, &cfg, &net, [1], t0);
    assert_eq!(f.windows["#flood"].joins, 1);
    f.windows.clear();
    f.last_burst = Some(t0);
    join_all(&mut f, &cfg, &net, [1], t0 + Duration::from_millis(5999));
    assert!(f.windows.is_empty());
    // A split does not hold the counting back (GNUWorld checks the last burst only).
    f.last_split = Some(t0 + Duration::from_secs(6));
    join_all(&mut f, &cfg, &net, [1], t0 + Duration::from_secs(6));
    assert_eq!(f.windows["#flood"].joins, 1);
}

#[test]
fn the_grace_periods() {
    let t0 = Instant::now();
    let grace = |burst: Option<u64>, split: Option<u64>, now: u64| Grace {
        now: t0 + Duration::from_secs(now),
        last_burst: burst.map(|s| t0 + Duration::from_secs(s)),
        last_split: split.map(|s| t0 + Duration::from_secs(s)),
        period: Duration::from_secs(6),
    };
    assert!(grace(None, None, 0).after_burst());
    assert!(grace(None, None, 0).half_passed());
    assert!(!grace(Some(0), None, 5).after_burst());
    assert!(grace(Some(0), None, 6).after_burst());
    assert!(!grace(Some(0), None, 2).half_passed());
    assert!(grace(Some(0), None, 3).half_passed());
    assert!(!grace(None, Some(0), 2).half_passed());
    assert!(grace(None, Some(0), 3).half_passed());
    assert!(grace(None, Some(0), 0).after_burst(), "a split is no burst");
    assert!(!grace(Some(0), Some(10), 12).half_passed());
}

/// The cross-channel tracker counts only while G-lines are on and the grace after a link is over.
#[test]
fn flood_joins_count_per_ip_only_with_glines_on() {
    let cfg = config("jc_cutoff = 2 jc_min_joins_per_ip_to_gline = 3");
    let net = flood_net(12, |_| "10.0.0.1".to_owned()).build();
    let now = Instant::now();
    let mut f = floods(&cfg, now);
    join_all(&mut f, &cfg, &net, [1, 2, 3], now);
    assert!(f.per_ip.is_empty());
    let mut f = floods(&cfg, now);
    f.gline_enable = true;
    join_all(&mut f, &cfg, &net, [1, 2], now);
    let rec = f.per_ip.get(ip("10.0.0.1")).unwrap();
    assert_eq!(rec.count, 2);
    assert_eq!(rec.nicks, ["u1", "u2"]);
    assert_eq!(rec.channels, ["#Flood"]);
    assert!(f.per_ip.take_pending().is_empty());
    join_all(&mut f, &cfg, &net, [3, 4], now);
    // Every join at or above the threshold puts the IP on the list again.
    assert_eq!(f.per_ip.take_pending(), [ip("10.0.0.1"), ip("10.0.0.1")]);
}

#[test]
fn the_tracker_starts_again_after_its_window() {
    let t0 = Instant::now();
    let window = Duration::from_secs(100);
    let mut t = IpTracker::new();
    let a = ip("10.0.0.1");
    t.add(a, "#a", "x", t0, window, 2);
    t.add(a, "#b", "y", t0 + window, window, 2);
    assert_eq!(
        t.get(a).unwrap().count,
        2,
        "exactly the window still counts"
    );
    assert_eq!(t.take_pending(), [a]);
    t.add(
        a,
        "#c",
        "z",
        t0 + window + Duration::from_secs(1),
        window,
        2,
    );
    let rec = t.get(a).unwrap();
    assert_eq!(
        (rec.count, rec.channels.clone(), rec.nicks.clone()),
        (1, vec!["#c".to_owned()], vec!["z".to_owned()])
    );
    t.add(ip("10.0.0.2"), "#a", "q", t0 + window, window, 9);
    t.expire(t0 + window * 2 + Duration::from_secs(1), window);
    assert!(t.get(a).is_some());
    assert!(t.get(ip("10.0.0.2")).is_none());
    assert_eq!(t.len(), 1);
}

/// The timer reports, queues the G-lines of each flooded channel once, then the tracker's, and empties the windows.
#[test]
fn the_join_timer_queues_and_starts_again() {
    let cfg = config(
        "jc_cutoff = 3 jc_gline_enable = true jc_min_jf_size_to_gline = 2 jc_min_join_to_gline = 1 \
         jc_min_joins_per_ip_to_gline = 100",
    );
    let net = flood_net(12, |n| format!("10.0.0.{}", n % 3)).build();
    let now = Instant::now();
    let mut f = floods(&cfg, now);
    join_all(&mut f, &cfg, &net, 1..=6, now);
    for s in 1..=6 {
        f.on_part(&net, "#flood", SessionId(s));
    }
    // A second channel with the same IPs.
    let mut f2net = net.clone();
    let c = f2net.channels.remove("#flood").unwrap();
    let mut other = c.clone();
    other.name = "#Other".to_owned();
    f2net.channels.insert("#flood".to_owned(), c);
    f2net.channels.insert("#other".to_owned(), other);
    for s in 1..=3 {
        f.on_join(&cfg, &f2net, &f2net.channels["#other"], SessionId(s), now);
    }
    for s in 1..=3 {
        f.on_part(&f2net, "#other", SessionId(s));
    }
    let out = f.process_joins(&cfg, &f2net, now);
    assert_eq!(
        out.queued, 3,
        "each IP once, the second channel's are queued already"
    );
    assert_eq!(f.queue.len(), 3);
    let warn: Vec<&str> = out
        .lines
        .iter()
        .filter(|(l, _)| *l == ConsoleLevel::Warn)
        .map(|(_, t)| t.as_str())
        .collect();
    assert_eq!(
        warn,
        [
            "Join flood over in #Flood. Total joins: 6. Total parts: 6. Total size: 12",
            "Glining the following clients from #Flood:  10.0.0.0[2]<u3,u6> 10.0.0.1[2]<u1,u4> 10.0.0.2[2]<u2,u5>",
            "Glining 6 floodbots from 3 different ips",
            "Join flood over in #Other. Total joins: 3. Total parts: 3. Total size: 12",
            "Glining the following clients from #Other:  10.0.0.0[1]<u3> 10.0.0.1[1]<u1> 10.0.0.2[1]<u2>",
            "Glining 3 floodbots from 3 different ips",
        ]
    );
    assert_eq!(
        out.lines.last().unwrap(),
        &(
            ConsoleLevel::Debug,
            "Clearing 2 records from the join counter.".to_owned()
        )
    );
    assert_eq!(f.windows().count(), 0);
    let again = f.process_joins(&cfg, &f2net, now);
    assert_eq!(again.queued, 0);
    assert_eq!(
        again.lines,
        [(
            ConsoleLevel::Debug,
            "Clearing 0 records from the join counter.".to_owned()
        )]
    );
}

/// The tracker's IPs are G-lined by the timer once each, unless queued already, and its old records are dropped.
#[test]
fn the_join_timer_glines_the_trackers_ips() {
    let cfg = config(
        "jc_cutoff = 2 jc_gline_enable = true jc_min_joins_per_ip_to_gline = 2 jc_joins_per_ip_time = \"10s\"",
    );
    let net = flood_net(12, |n| format!("10.0.0.{}", n % 2)).build();
    let now = Instant::now();
    let mut f = floods(&cfg, now);
    join_all(&mut f, &cfg, &net, 1..=4, now);
    let out = f.process_joins(&cfg, &net, now);
    // The flood itself is too small to G-line (jc_min_jf_size_to_gline 20): the tracker G-lines.
    let warn: Vec<&str> = out.lines.iter().map(|(_, t)| t.as_str()).collect();
    assert_eq!(
        warn[warn.len() - 3..],
        [
            "Glining the following clients: 10.0.0.1[2]<u1,u3>(#Flood) 10.0.0.0[2]<u2,u4>(#Flood)",
            "Glining 2 different ips for multiple joins during join floods",
            "Clearing 1 records from the join counter.",
        ]
    );
    assert_eq!(out.queued, 2);
    assert!(f.queue.contains("*@10.0.0.0") && f.queue.contains("*@10.0.0.1"));
    assert_eq!(f.per_ip.len(), 2);
    f.process_joins(&cfg, &net, now + Duration::from_secs(11));
    assert!(f.per_ip.is_empty());
}

#[test]
fn nick_changes_count_in_big_channels_that_are_not_exceptional() {
    let cfg = config("nc_cutoff = 2");
    let net = flood_net(12, |n| format!("10.0.0.{n}"))
        .channel("#small")
        .member("#small", 1, false, false)
        .channel("#Except")
        .build();
    let mut net = net;
    let mut except = net.channels["#flood"].clone();
    except.name = "#Except".to_owned();
    net.channels.insert("#except".to_owned(), except);
    net.users
        .get_mut(&SessionId(1))
        .unwrap()
        .channels
        .insert("#except".to_owned());
    let mut f = Floods::new(&cfg);
    let exceptional = |c: &str| c.eq_ignore_ascii_case("#except");
    assert!(
        f.on_nick_change(&cfg, 10, &net, SessionId(1), exceptional)
            .is_empty()
    );
    assert_eq!(
        f.on_nick_change(&cfg, 10, &net, SessionId(1), exceptional),
        ["#Flood is being nick flooded."]
    );
    assert!(
        f.on_nick_change(&cfg, 10, &net, SessionId(2), exceptional)
            .is_empty()
    );
    assert!(
        f.on_nick_change(&cfg, 10, &net, SessionId(404), exceptional)
            .is_empty()
    );
    assert_eq!(f.nicks.len(), 1);
    // A smaller channel_cutoff (SET CC) counts #small too.
    f.on_nick_change(&cfg, 1, &net, SessionId(1), exceptional);
    assert_eq!(f.nicks["#small"].1, 1);
    let lines = f.process_nicks(&cfg, &net);
    assert_eq!(
        lines,
        [
            (
                ConsoleLevel::Warn,
                "Nick flood over in #Flood. Total nick changes: 4. Total size: 12".to_owned()
            ),
            (
                ConsoleLevel::Debug,
                "Clearing 2 records from the nick counter.".to_owned()
            ),
        ]
    );
    assert!(f.nicks.is_empty());
    // A channel gone by the timer is left out.
    f.on_nick_change(&cfg, 10, &net, SessionId(1), exceptional);
    f.on_nick_change(&cfg, 10, &net, SessionId(1), exceptional);
    let mut gone = net.clone();
    gone.channels.remove("#flood");
    assert_eq!(
        f.process_nicks(&cfg, &gone),
        [(
            ConsoleLevel::Debug,
            "Clearing 1 records from the nick counter.".to_owned()
        )]
    );
}
