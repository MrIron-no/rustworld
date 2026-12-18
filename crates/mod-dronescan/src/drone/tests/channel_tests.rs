//! Each channel test, its variable and its status.

use rustworld_mesh::{SessionId, State};
use rustworld_util::irc::casefold;

use super::super::channel_tests::*;
use super::super::score::{ClientScore, Scores};
use super::{Spec, close, config, network};

/// Runs `test` on `#c` of `net` with `scores` and a channel margin of 0.5.
fn passes(test: &dyn ChannelTest, net: &State, scores: &Scores) -> bool {
    let cx = TestCx {
        net,
        scores,
        channel_margin: 0.5,
    };
    test.is_normal(&cx, &net.channels[&casefold("#c")])
}

/// Members 1..=n of `#c`; those in `ops` opped.
fn members(n: u128, ops: &[u128]) -> State {
    let nicks: Vec<String> = (1..=n).map(|i| format!("n{i}")).collect();
    let specs: Vec<Spec<'_>> = (1..=n)
        .map(|i| Spec {
            session: i,
            nick: &nicks[usize::try_from(i - 1).unwrap()],
            realname: "r",
            chserv: false,
            channels: if ops.contains(&i) {
                &[("#c", true)]
            } else {
                &[("#c", false)]
            },
        })
        .collect();
    network(&specs)
}

fn scores(list: &[(u128, f64, bool)]) -> Scores {
    list.iter()
        .map(|&(s, score, normal)| (SessionId(s), ClientScore { score, normal }))
        .collect()
}

#[test]
fn the_battery_is_gnuworlds_six_tests_in_order_with_weight_ten() {
    let tests = battery(&config().tests);
    let names: Vec<&str> = tests.iter().map(|t| t.name()).collect();
    assert_eq!(
        names,
        [
            "ABNORMALS",
            "COMMONREAL",
            "HASALLOP",
            "HASOP",
            "MAXCHANS",
            "RANGE"
        ]
    );
    assert!(tests.iter().all(|t| t.weight() == 10));
    let status: Vec<String> = tests.iter().map(|t| t.status()).collect();
    assert_eq!(
        status,
        [
            "",
            "realCutoff: 4",
            "",
            "",
            "maxChans: 2",
            "channelRange: 0.2"
        ]
    );
    assert_eq!(
        tests[0].description(),
        "Checks for the percentage of normal clients."
    );
}

#[test]
fn abnormals_fails_above_the_channel_margin() {
    let net = members(4, &[]);
    // 2 of 4 abnormal is 0.5, not above the margin of 0.5.
    let two = scores(&[(1, 1.0, false), (2, 1.0, false), (3, 1.0, true)]);
    assert!(passes(&Abnormals, &net, &two));
    let three = scores(&[(1, 1.0, false), (2, 1.0, false), (3, 1.0, false)]);
    assert!(!passes(&Abnormals, &net, &three));
    // A member never scored counts as normal.
    assert!(passes(&Abnormals, &net, &Scores::new()));
}

#[test]
fn commonreal_fails_when_real_cutoff_members_share_a_real_name() {
    let mut net = members(5, &[]);
    for (s, real) in [
        (1, "same"),
        (2, "same"),
        (3, "same"),
        (4, "Same"),
        (5, "other"),
    ] {
        net.users.get_mut(&SessionId(s)).unwrap().realname = real.to_owned();
    }
    assert!(!passes(
        &CommonReal { real_cutoff: 3 },
        &net,
        &Scores::new()
    ));
    assert!(
        passes(&CommonReal { real_cutoff: 4 }, &net, &Scores::new()),
        "compared exactly"
    );
}

#[test]
fn hasallop_fails_when_every_member_is_opped() {
    assert!(!passes(&HasAllOp, &members(3, &[1, 2, 3]), &Scores::new()));
    assert!(passes(&HasAllOp, &members(3, &[1, 2]), &Scores::new()));
}

#[test]
fn hasop_fails_without_an_op() {
    assert!(!passes(&HasOp, &members(3, &[]), &Scores::new()));
    assert!(passes(&HasOp, &members(3, &[2]), &Scores::new()));
}

#[test]
fn maxchans_needs_three_members_in_max_chans_channels() {
    let mut b = rustworld_mesh::testkit::StateBuilder::new();
    for i in 1..=4u128 {
        b = b
            .user(i, &format!("n{i}"), "u", "h", "10.0.0.1")
            .member("#c", i, false, false);
    }
    // 1 and 2 are in two channels, 3 in three.
    for (s, c) in [(1, "#x"), (2, "#x"), (3, "#x"), (3, "#y")] {
        b = b.member(c, s, false, false);
    }
    let net = b.build();
    assert!(passes(&MaxChans { max_chans: 2 }, &net, &Scores::new()));
    assert!(!passes(&MaxChans { max_chans: 3 }, &net, &Scores::new()));
    assert!(passes(&MaxChans { max_chans: 1 }, &net, &Scores::new()));
}

#[test]
fn range_fails_when_the_scores_are_close() {
    let net = members(3, &[]);
    let wide = scores(&[(1, 0.5, true), (2, 0.75, true), (3, 0.625, true)]);
    assert!(passes(&Range { channel_range: 0.2 }, &net, &wide));
    assert!(
        !passes(
            &Range {
                channel_range: 0.25
            },
            &net,
            &wide
        ),
        "0.25 is not above 0.25"
    );
    let narrow = scores(&[(1, 0.5, true), (2, 0.55, true), (3, 0.6, true)]);
    assert!(!passes(&Range { channel_range: 0.2 }, &net, &narrow));
}

/// A score of 0 (a client never scored) restarts GNUWorld's lowest score.
#[test]
fn range_keeps_gnuworlds_lowest_score() {
    let net = members(3, &[]);
    // 1 scores 0.1, 2 is never scored (0), 3 scores 0.9: GNUWorld's lowest ends at 0.9 (0 resets it).
    let s = scores(&[(1, 0.1, true), (3, 0.9, true)]);
    let (min, max) = score_range(&s, &net.channels[&casefold("#c")]);
    assert!(close(min, 0.9) && close(max, 0.9));
    assert!(!passes(&Range { channel_range: 0.2 }, &net, &s));
}

#[test]
fn variables_are_set_by_their_upper_case_name() {
    let mut tests = battery(&config().tests);
    let mut set = |var: &str, value: &str| -> Vec<SetVariable> {
        tests
            .iter_mut()
            .map(|t| t.set_variable(var, value))
            .collect()
    };
    use SetVariable::{NotMine as N, Set as S};
    assert_eq!(set("REALCUTOFF", "6"), [N, S, N, N, N, N]);
    assert_eq!(set("MAXCHANS", "3"), [N, N, N, N, S, N]);
    // A fraction, where GNUWorld's atoi read 0.
    assert_eq!(set("CHANNELRANGE", "0.35"), [N, N, N, N, N, S]);
    assert_eq!(set("realCutoff", "6"), [N, N, N, N, N, N]);
    assert_eq!(set("BOGUS", "1"), [N, N, N, N, N, N]);
    let status: Vec<String> = tests.iter().map(|t| t.status()).collect();
    assert_eq!(
        status,
        [
            "",
            "realCutoff: 6",
            "",
            "",
            "maxChans: 3",
            "channelRange: 0.35"
        ]
    );
}

#[test]
fn bad_values_are_refused_and_change_nothing() {
    let mut c = CommonReal { real_cutoff: 4 };
    for bad in ["x", "-1", "1.5", ""] {
        assert!(
            matches!(c.set_variable("REALCUTOFF", bad), SetVariable::Invalid(_)),
            "{bad}"
        );
    }
    assert_eq!(c.real_cutoff, 4);
    let mut m = MaxChans { max_chans: 2 };
    assert!(matches!(
        m.set_variable("MAXCHANS", "two"),
        SetVariable::Invalid(_)
    ));
    assert_eq!(m.max_chans, 2);
    let mut r = Range { channel_range: 0.2 };
    for bad in ["x", "1.5", "-0.1", "NaN"] {
        assert!(
            matches!(r.set_variable("CHANNELRANGE", bad), SetVariable::Invalid(_)),
            "{bad}"
        );
    }
    assert!(close(r.channel_range, 0.2));
}
