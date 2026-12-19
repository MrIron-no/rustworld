//! The detector: settings, calibration and scores, the vote, the triggers and the active list.

use std::time::Duration;

use rustworld_mesh::{SessionId, State};
use rustworld_util::irc::casefold;

use super::super::Detector;
use super::{close, config, network_of, plain};

/// `#drones`: users 1..=10, one real name, no op (fails COMMONREAL, HASOP, MAXCHANS and RANGE uncalibrated: 40).
/// `#small`: users 11..=13, the same. `#fine`: users 21..=30, distinct real names, one op (fails MAXCHANS and RANGE:
/// 20). User 1 is in `#small` too.
fn net() -> State {
    let drones: &[(&str, bool)] = &[("#drones", false)];
    let small: &[(&str, bool)] = &[("#small", false)];
    let both: &[(&str, bool)] = &[("#small", false), ("#drones", false)];
    let fine: &[(&str, bool)] = &[("#fine", false)];
    let fine_op: &[(&str, bool)] = &[("#fine", true)];
    let mut users = plain(1, 10, drones);
    users[0].3 = both;
    for u in &mut users {
        u.2 = "bot".to_owned();
    }
    let mut smalls = plain(11, 3, small);
    for u in &mut smalls {
        u.2 = "bot".to_owned();
    }
    users.extend(smalls);
    let mut fines = plain(21, 10, fine);
    fines[0].3 = fine_op;
    users.extend(fines);
    network_of(&users)
}

#[test]
fn a_channel_voted_abnormal_is_reported_and_goes_on_the_active_list() {
    let net = net();
    let mut d = Detector::new(&config());
    let drones = &net.channels[&casefold("#drones")];
    assert_eq!(d.verdict(&net, drones).failed, 40);
    let line = d.check_channel(&net, drones, 5_000).unwrap();
    assert!(line.starts_with("[40] (  10) #drones +"), "{line}");
    let fine = &net.channels[&casefold("#fine")];
    assert_eq!(d.verdict(&net, fine).failed, 20);
    assert_eq!(d.check_channel(&net, fine, 5_000), None);
    let active: Vec<(&str, u64, u64)> = d
        .active()
        .map(|(_, a)| (a.name.as_str(), a.last_join_ms, a.last_nick_ms))
        .collect();
    assert_eq!(active, [("#drones", 5_000, 0)]);
}

#[test]
fn the_vote_cutoff_decides() {
    let net = net();
    let mut d = Detector::new(&config());
    d.settings.vote_cutoff = 41;
    assert_eq!(
        d.check_channel(&net, &net.channels[&casefold("#drones")], 0),
        None
    );
    d.settings.vote_cutoff = 20;
    assert!(
        d.check_channel(&net, &net.channels[&casefold("#fine")], 0)
            .is_some()
    );
}

/// GNUWorld's checkChannels skips only the channels below channelCutoff (dronescan.cc 1956-1983), exceptional ones
/// included; the periodic calibration's skipping of active channels is RustWorld's.
#[test]
fn checking_every_channel_skips_small_and_optionally_active_ones() {
    let net = net();
    let mut d = Detector::new(&config());
    let sweep = d.check_channels(&net, 0, false);
    assert_eq!((sweep.channels, sweep.failures, sweep.drones), (3, 1, 10));
    // A smaller cutoff takes #small in.
    d.settings.channel_cutoff = 3;
    assert_eq!(d.check_channels(&net, 0, false).failures, 2);
    // Active channels: checked (and reported) again, or skipped.
    assert_eq!(d.check_channels(&net, 9, false).reports.len(), 2);
    let again = d.check_channels(&net, 10, true);
    assert_eq!((again.channels, again.failures), (3, 0));
    let joins: Vec<u64> = d.active().map(|(_, a)| a.last_join_ms).collect();
    assert_eq!(joins, [9, 9], "skipped channels keep their time");
}

#[test]
fn a_join_checks_a_channel_once_then_refreshes_its_last_join() {
    let net = net();
    let mut d = Detector::new(&config());
    assert_eq!(d.on_join(&net, "#none", 1, |_| false), None);
    assert_eq!(
        d.on_join(&net, "#small", 1, |_| false),
        None,
        "below channel_cutoff"
    );
    assert_eq!(d.on_join(&net, "#DRONES", 1, |_| true), None, "exceptional");
    assert_eq!(d.active().count(), 0);
    assert!(d.on_join(&net, "#DRONES", 2, |_| false).is_some());
    assert_eq!(
        d.on_join(&net, "#drones", 7, |_| false),
        None,
        "already active"
    );
    let (_, a) = d.active().next().unwrap();
    assert_eq!((a.last_join_ms, a.last_nick_ms), (7, 0));
    assert_eq!(d.on_join(&net, "#fine", 7, |_| false), None);
}

/// GNUWorld's `handleNickChange` (never called there) stopped at the first small channel and its `setLastNick` wrote
/// the last join; here every channel is visited and the last nick change is kept apart.
#[test]
fn a_nick_change_checks_each_channel_of_the_user() {
    let net = net();
    let mut d = Detector::new(&config());
    // User 1 is in #small (skipped) and #drones.
    let reports = d.on_nick_change(&net, SessionId(1), 3, |_| false);
    assert_eq!(reports.len(), 1);
    assert!(reports[0].contains("#drones"));
    assert!(
        d.on_nick_change(&net, SessionId(1), 8, |_| false)
            .is_empty()
    );
    let (_, a) = d.active().next().unwrap();
    assert_eq!((a.last_join_ms, a.last_nick_ms), (3, 8));
    assert!(
        d.on_nick_change(&net, SessionId(99), 8, |_| false)
            .is_empty()
    );
    let mut d = Detector::new(&config());
    assert!(d.on_nick_change(&net, SessionId(1), 3, |_| true).is_empty());
}

#[test]
fn channels_expire_dc_interval_after_their_last_join() {
    let net = net();
    let mut d = Detector::new(&config());
    d.on_join(&net, "#drones", 1_000, |_| false);
    let dc = Duration::from_secs(600);
    assert!(d.expire(600_999, dc).is_empty());
    // A nick change does not keep it.
    d.on_nick_change(&net, SessionId(1), 600_500, |_| false);
    assert_eq!(d.expire(601_000, dc), ["#drones"]);
    assert_eq!(d.active().count(), 0);
    assert!(d.expire(0, dc).is_empty());
}

#[test]
fn clients_are_scored_at_calibration_and_when_they_connect() {
    let mut net = net();
    let mut d = Detector::new(&config());
    // Nothing is scored before the first calibration.
    d.score_new(&net, SessionId(1));
    d.rescore(&net);
    assert!(d.scores().is_empty() && d.calibration().is_none());
    d.calibrate(&net);
    assert_eq!(d.scores().len(), net.users.len());
    // A client that connects later is scored against the same table; one that leaves is forgotten.
    let mut extra = rustworld_mesh::testkit::StateBuilder::new()
        .user(50, "u1x", "u", "h", "10.0.0.1")
        .build();
    let user = extra.users.remove(&SessionId(50)).unwrap();
    net.users.insert(SessionId(50), user);
    let before = d.calibration().unwrap().clone();
    d.score_new(&net, SessionId(50));
    assert!(close(
        d.client(SessionId(50)).unwrap().score,
        before.score("u1x")
    ));
    assert_eq!(d.calibration(), Some(&before));
    d.forget(SessionId(50));
    assert_eq!(d.client(SessionId(50)), None);
    // A calibration starts again from the network: a client gone from it loses its score.
    d.score_new(&net, SessionId(50));
    net.users.remove(&SessionId(50));
    d.calibrate(&net);
    assert_eq!(d.client(SessionId(50)), None);
}

#[test]
fn rescoring_applies_a_new_nick_margin_to_the_same_table() {
    let net = net();
    let mut d = Detector::new(&config());
    let calibration = d.calibrate(&net).clone();
    let abnormal = |d: &Detector| net.users.keys().filter(|s| !d.is_normal(**s)).count();
    d.settings.nick_margin = 1.0;
    d.rescore(&net);
    let wide = abnormal(&d);
    d.settings.nick_margin = 0.0;
    d.rescore(&net);
    assert!(abnormal(&d) > wide);
    assert_eq!(d.calibration(), Some(&calibration));
}

#[test]
fn settings_take_test_variables_by_name() {
    let mut d = Detector::new(&config());
    assert_eq!(
        d.settings.set_test_variable("MAXCHANS", "5"),
        Some("MAXCHANS")
    );
    assert_eq!(d.settings.set_test_variable("NOPE", "5"), None);
    // GNUWorld's tests take any value (RANGETest.cc 56-63).
    assert_eq!(
        d.settings.set_test_variable("CHANNELRANGE", "2"),
        Some("RANGE")
    );
    let status: Vec<String> = d.settings.tests.iter().map(|t| t.status()).collect();
    assert_eq!(status[4], "maxChans: 5");
    assert_eq!(status[5], "channelRange: 2");
}

/// The active list is keyed by the exact channel name, as GNUWorld's `droneChannels` (`std::map<string>`), so LIST
/// ACTIVE and the expiry list `#B` before `#a`; a join finds the channel by its name.
#[test]
fn the_active_list_is_in_exact_name_order() {
    let mut net = net();
    for (from, to) in [("#drones", "#B"), ("#fine", "#a")] {
        let mut c = net.channels.remove(&casefold(from)).unwrap();
        c.name = to.to_owned();
        net.channels.insert(casefold(to), c);
    }
    let mut d = Detector::new(&config());
    d.settings.vote_cutoff = 0;
    d.settings.channel_cutoff = 5;
    assert_eq!(d.check_channels(&net, 1, false).failures, 2);
    let names: Vec<&str> = d.active().map(|(k, _)| k.as_str()).collect();
    assert_eq!(names, ["#B", "#a"]);
    assert_eq!(d.on_join(&net, "#b", 7, |_| false), None);
    assert_eq!(d.active().next().unwrap().1.last_join_ms, 7);
    assert_eq!(d.expire(100, Duration::from_millis(50)), ["#B", "#a"]);
}
