//! A golden network: GNUWorld's verdicts, worked out by hand from its algorithm (`calculateEntropy`,
//! `setClientState`, the six `*Test.cc` and `checkChannel`), with the default settings.
//!
//! The network, 24 clients:
//!
//! - ten drones `qqqqq0` … `qqqqq9`, real name `bot`, only in `#drones`, unopped;
//! - ten users `alice` … `judy`, real names `Alice Smith` …, in `#lobby` and `#chat`; `alice` opped in `#lobby`,
//!   `bob` in `#chat`;
//! - the service `X` (`+k`), real name `Channel Service`, opped in `#lobby`;
//! - `trudyabc1` (real name `trudyabc-real`), `qab` (`Q A`) and `qba` (`qba`), in `#lobby`.
//!
//! By hand:
//!
//! - `q` appears 5 × 10 + 2 = 52 times over 24 nicks: frequency 52/24 = 13/6. `0` appears once (1/24); `1` twice
//!   (`qqqqq1`, `trudyabc1`: 2/24).
//! - `qqqqq0` scores (5 × 13/6 + 1/24) / 6 = 261/144 = 1.8125; `qqqqq1` (5 × 13/6 + 2/24) / 6 = 262/144.
//! - The scores of the 23 clients without `+k` add up to 21.893518…; divided by all **24** clients (GNUWorld's
//!   denominator) the average is 0.912229…, so a client is normal from 0.821 to 1.003 (`nick_margin` 0.1).
//! - `qab` and `qba` both score (52/24 + 9/24 + 5/24) / 3 = 66/72 = 0.916… (`a` appears 9 times, `b` 5): normal,
//!   but `qba`'s real name begins as its nick does, so it is abnormal. `X` is a service: normal. Every other client is abnormal (drones near 1.81, the users
//!   between 0.09 and 0.21).
//! - `#drones` (10): all abnormal (ABNORMALS fails), one real name ten times (COMMONREAL fails), no op (HASOP fails),
//!   everyone in one channel (MAXCHANS fails), range 262/144 − 261/144 ≈ 0.007 (RANGE fails): **50**, reported.
//! - `#lobby` (14): 12 abnormal of 14 (ABNORMALS fails), the rest pass (range 0.916 − 0.041, `X` the lowest): **10**.
//! - `#chat` (10): all abnormal (ABNORMALS fails), `bob` opped, range 0.208 − 0.094 (RANGE fails): **20**.

use rustworld_mesh::{SessionId, State};
use rustworld_util::irc::casefold;

use super::super::{Detector, TestResult};
use super::{Spec, close, config, network};

const LOBBY_CHAT: &[(&str, bool)] = &[("#lobby", false), ("#chat", false)];

fn golden() -> State {
    let drones: Vec<String> = (0..10).map(|i| format!("qqqqq{i}")).collect();
    let names = [
        "alice", "bob", "carol", "dave", "erin", "frank", "grace", "heidi", "ivan", "judy",
    ];
    let reals: Vec<String> = names
        .iter()
        .map(|n| format!("{}{} Smith", n[..1].to_ascii_uppercase(), &n[1..]))
        .collect();
    let mut specs: Vec<Spec<'_>> = drones
        .iter()
        .zip(1u128..)
        .map(|(nick, session)| Spec {
            session,
            nick,
            realname: "bot",
            chserv: false,
            channels: &[("#drones", false)],
        })
        .collect();
    for ((nick, real), session) in names.iter().zip(&reals).zip(11u128..) {
        let channels: &[(&str, bool)] = match *nick {
            "alice" => &[("#lobby", true), ("#chat", false)],
            "bob" => &[("#lobby", false), ("#chat", true)],
            _ => LOBBY_CHAT,
        };
        specs.push(Spec {
            session,
            nick,
            realname: real,
            chserv: false,
            channels,
        });
    }
    for (session, nick, realname, chserv, op) in [
        (21, "X", "Channel Service", true, true),
        (22, "trudyabc1", "trudyabc-real", false, false),
        (23, "qab", "Q A", false, false),
        (24, "qba", "qba", false, false),
    ] {
        specs.push(Spec {
            session,
            nick,
            realname,
            chserv,
            channels: if op {
                &[("#lobby", true)]
            } else {
                &[("#lobby", false)]
            },
        });
    }
    network(&specs)
}

#[test]
fn the_calibration_is_gnuworlds() {
    let net = golden();
    let mut d = Detector::new(&config());
    let c = d.calibrate(&net).clone();
    assert_eq!(c.total_nicks, 24);
    assert!(close(c.frequency(b'q'), 52.0 / 24.0));
    assert!(close(c.score("qqqqq0"), 261.0 / 144.0));
    assert!(close(c.score("qqqqq1"), 262.0 / 144.0));
    assert!(close(c.total_score, 21.893_518_518_518_52));
    assert!(close(c.average, 21.893_518_518_518_52 / 24.0));
    // Not the mean over the 23 clients that were summed.
    assert!(!close(c.average, 21.893_518_518_518_52 / 23.0));
    assert!(close(c.score("qab"), 66.0 / 72.0));
}

#[test]
fn every_client_gets_gnuworlds_state() {
    let net = golden();
    let mut d = Detector::new(&config());
    d.calibrate(&net);
    let normal: Vec<u128> = (1..=24).filter(|s| d.is_normal(SessionId(*s))).collect();
    assert_eq!(normal, [21, 23], "X (a service) and qab");
    assert!(close(
        d.client(SessionId(24)).unwrap().score,
        d.client(SessionId(23)).unwrap().score
    ));
    assert!(close(
        d.client(SessionId(11)).unwrap().score,
        0.208_333_333_333_333_34
    ));
    assert!(close(d.client(SessionId(21)).unwrap().score, 1.0 / 24.0));
}

fn results(failed: &[&'static str]) -> Vec<TestResult> {
    [
        "ABNORMALS",
        "COMMONREAL",
        "HASALLOP",
        "HASOP",
        "MAXCHANS",
        "RANGE",
    ]
    .into_iter()
    .map(|name| TestResult {
        name,
        passed: !failed.contains(&name),
    })
    .collect()
}

#[test]
fn every_channel_gets_gnuworlds_verdict() {
    let net = golden();
    let mut d = Detector::new(&config());
    d.calibrate(&net);
    let verdict = |name: &str| d.verdict(&net, &net.channels[&casefold(name)]);
    let drones = verdict("#drones");
    assert_eq!(drones.failed, 50);
    assert_eq!(
        drones.results,
        results(&["ABNORMALS", "COMMONREAL", "HASOP", "MAXCHANS", "RANGE"])
    );
    let lobby = verdict("#lobby");
    assert_eq!((lobby.failed, lobby.results), (10, results(&["ABNORMALS"])));
    let chat = verdict("#chat");
    assert_eq!(
        (chat.failed, chat.results),
        (20, results(&["ABNORMALS", "RANGE"]))
    );
}

#[test]
fn only_the_drone_channel_is_reported() {
    let net = golden();
    let mut d = Detector::new(&config());
    d.calibrate(&net);
    let sweep = d.check_channels(&net, 0, |_| false, false);
    assert_eq!((sweep.channels, sweep.failures, sweep.drones), (3, 1, 10));
    assert_eq!(
        sweep.reports,
        ["[50] (  10) #drones +                     (0s)"]
    );
    let active: Vec<&str> = d.active().map(|(_, a)| a.name.as_str()).collect();
    assert_eq!(active, ["#drones"]);
}
