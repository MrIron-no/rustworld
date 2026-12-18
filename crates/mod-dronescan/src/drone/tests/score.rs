//! The calibration, the score and the abnormal rule.

use rustworld_mesh::{SessionId, State};

use super::super::score::{Calibration, Scores, client_state, is_normal, score_of};
use super::{Spec, close, network};

fn user(session: u128, nick: &'static str, realname: &'static str, chserv: bool) -> Spec<'static> {
    Spec {
        session,
        nick,
        realname,
        chserv,
        channels: &[],
    }
}

/// `aa`, `ab` and the service `b`: `a` appears 3 times over 3 nicks, `b` twice.
fn three() -> State {
    network(&[
        user(1, "aa", "first", false),
        user(2, "ab", "second", false),
        user(3, "b", "service", true),
    ])
}

#[test]
fn frequencies_are_per_nick_not_per_character() {
    let c = Calibration::from_state(&three());
    assert_eq!(c.total_nicks, 3);
    assert!(close(c.frequency(b'a'), 3.0 / 3.0));
    assert!(close(c.frequency(b'b'), 2.0 / 3.0));
    assert!(close(c.frequency(b'z'), 0.0));
}

#[test]
fn a_score_is_the_mean_frequency_of_the_nick_bytes() {
    let c = Calibration::from_state(&three());
    assert!(close(c.score("aa"), 1.0));
    assert!(close(c.score("ab"), (1.0 + 2.0 / 3.0) / 2.0));
    assert!(close(c.score("b"), 2.0 / 3.0));
    assert!(close(c.score("zzz"), 0.0));
    assert!(close(c.score(""), 0.0));
    // Bytes are compared as they are: case matters.
    assert!(close(c.score("AA"), 0.0));
}

/// The average sums the scores of the clients without `+k` but divides by every client: GNUWorld's denominator.
#[test]
fn the_average_divides_by_every_client_service_included() {
    let c = Calibration::from_state(&three());
    let without_service = 1.0 + (1.0 + 2.0 / 3.0) / 2.0;
    assert!(close(c.total_score, without_service));
    assert!(close(c.average, without_service / 3.0));
    assert!(!close(c.average, without_service / 2.0));
}

#[test]
fn an_empty_network_calibrates_to_zero() {
    let c = Calibration::from_state(&State::new());
    assert_eq!(c.total_nicks, 0);
    assert!(close(c.average, 0.0));
    assert!(close(c.score("abc"), 0.0));
}

/// `a` 7 times, `b` 5 and `c` 4 over four nicks: frequencies 1.75, 1.25 and 1; scores `aaaa` 1.75, `aaab` 1.625,
/// `bbbb` 1.25, `cccc` 1; the average 5.625 / 4 = 1.40625.
fn spread() -> State {
    network(&[
        user(1, "aaaa", "x", false),
        user(2, "aaab", "x", false),
        user(3, "bbbb", "x", false),
        user(4, "cccc", "x", false),
    ])
}

#[test]
fn a_score_outside_the_margin_is_abnormal() {
    let net = spread();
    let c = Calibration::from_state(&net);
    assert!(close(c.average, 1.40625));
    let state = |s: u128, margin: f64| client_state(&c, margin, &net.users[&SessionId(s)]);
    assert!(close(state(2, 0.0).score, 1.625));
    // 0.2: from 1.125 to 1.6875.
    let normal: Vec<bool> = (1..=4).map(|s| state(s, 0.2).normal).collect();
    assert_eq!(normal, [false, true, true, false]);
    // 0.25: from 1.0546875 to 1.7578125.
    let normal: Vec<bool> = (1..=4).map(|s| state(s, 0.25).normal).collect();
    assert_eq!(normal, [true, true, true, false]);
    // 0: only the average itself would be normal.
    assert!((1..=4).all(|s| !state(s, 0.0).normal));
}

#[test]
fn the_first_eight_bytes_of_nick_and_realname_equal_are_abnormal() {
    let net = network(&[
        user(1, "abababab1", "abababab-anything", false),
        user(2, "abab", "abab", false),
        user(3, "abba", "abba and more", false),
        user(4, "BAAB", "baab", false),
        user(5, "babababa", "babababb", false),
    ]);
    // A margin this wide keeps every score normal: only the real name decides.
    let c = Calibration::from_state(&net);
    let normal = |s: u128| client_state(&c, 100.0, &net.users[&SessionId(s)]).normal;
    assert!(!normal(1), "the same first 8 bytes");
    assert!(!normal(2), "the whole of a shorter nick, ended alike");
    assert!(
        normal(3),
        "strncmp sees the nick end before the real name does"
    );
    assert!(normal(4), "case matters");
    assert!(normal(5), "the eighth byte differs");
}

#[test]
fn a_service_is_always_normal() {
    let net = network(&[user(1, "aaaa", "aaaa", true), user(2, "b", "x", false)]);
    let c = Calibration::from_state(&net);
    let s = client_state(&c, 0.0, &net.users[&SessionId(1)]);
    assert!(s.normal);
    assert!(close(s.score, 2.0), "a service still has its score");
}

#[test]
fn a_client_never_scored_is_normal_with_score_zero() {
    let mut scores = Scores::new();
    assert!(is_normal(&scores, SessionId(1)));
    assert!(close(score_of(&scores, SessionId(1)), 0.0));
    scores.insert(
        SessionId(1),
        super::super::score::ClientScore {
            score: 0.5,
            normal: false,
        },
    );
    assert!(!is_normal(&scores, SessionId(1)));
    assert!(close(score_of(&scores, SessionId(1)), 0.5));
}
