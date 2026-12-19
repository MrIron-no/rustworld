//! The report line and GNUWorld's `Duration`.

use rustworld_mesh::testkit::StateBuilder;
use rustworld_mesh::{Channel, Stamp};
use rustworld_util::irc::casefold;

use super::super::report::{duration_string, report_line};

#[test]
fn durations_are_gnuworlds() {
    for (secs, text) in [
        (0, "0s"),
        (5, "5s"),
        (60, "1m"),
        (65, "1m5s"),
        (3600, "1h"),
        (3605, "1h5s"),
        (86_400, "1d"),
        (90_061, "1d1h1m1s"),
        (172_800 + 120, "2d2m"),
    ] {
        assert_eq!(duration_string(secs), text, "{secs}");
    }
}

/// dronescan.cc 4464-4500 on a negative duration: C's `/` and `%` truncate, no unit above zero is printed, and the
/// seconds' remainder is printed because nothing came before.
#[test]
fn negative_durations_print_as_gnuworlds() {
    for (secs, text) in [(-5, "-5s"), (-3700, "-40s"), (-90_000, "0s"), (-60, "0s")] {
        assert_eq!(duration_string(secs), text, "{secs}");
    }
}

/// `#Drones` with `n` members, created at 1 700 000 000 s.
fn channel(n: u128) -> Channel {
    let mut b = StateBuilder::new();
    for i in 1..=n {
        b = b
            .user(i, &format!("n{i}"), "u", "h", "10.0.0.1")
            .member("#Drones", i, false, false);
    }
    let mut c = b.build().channels.remove(&casefold("#Drones")).unwrap();
    c.created = Stamp {
        wall_ms: 1_700_000_000_000,
        ..Stamp::ZERO
    };
    c
}

const NOW: u64 = 1_700_000_000_000 + 90_061_000;

#[test]
fn a_report_is_padded_to_forty_bytes_then_the_age() {
    let c = channel(12);
    assert_eq!(
        report_line(30, &c, NOW),
        "[30] (  12) #Drones +                     (1d1h1m1s)"
    );
    assert_eq!(report_line(30, &c, NOW).find("  (1d"), Some(40));
}

#[test]
fn the_modes_are_i_r_k_l_with_key_and_limit() {
    let mut c = channel(3);
    c.modes.invite_only = true;
    c.modes.reg_only = true;
    c.modes.secret = true;
    c.modes.key = Some("sekrit".to_owned());
    c.modes.limit = Some(50);
    assert_eq!(
        report_line(60, &c, NOW),
        "[60] (   3) #Drones +irkl sekrit 50       (1d1h1m1s)"
    );
    c.modes = Default::default();
    c.modes.limit = Some(7);
    assert_eq!(
        report_line(40, &c, NOW),
        "[40] (   3) #Drones +l 7                  (1d1h1m1s)"
    );
}

/// A channel created in the future has a negative age, printed as GNUWorld's `Ago` prints it (dronescan.cc
/// 4503-4510): 1 - 1 700 000 000 s keeps -19 s.
#[test]
fn a_long_line_is_not_cut_and_a_future_channel_has_a_negative_age() {
    let mut c = channel(1000);
    c.name = "#a-very-long-channel-name-indeed".to_owned();
    assert_eq!(
        report_line(50, &c, 1_000),
        "[50] (1000) #a-very-long-channel-name-indeed +   (-19s)"
    );
}
