//! Nick scores: GNUWorld's `calculateEntropy` and `setClientState`.
//!
//! GNUWorld calls the score "entropy", but it is no Shannon entropy: it is the **mean global frequency** of the nick's
//! characters.
//!
//! - **Calibration** ([`Calibration::from_state`]) counts every byte of every nick on the network, `+k` clients
//!   included, and divides each count by the number of nicks (not of characters): `freq[c]` is how often `c` appears
//!   per nick.
//! - **A nick's score** ([`Calibration::score`]) is the mean of `freq[c]` over its bytes.
//! - **The average** is the sum of the scores of the clients without `+k`, divided by the number of **all** clients
//!   (`+k` ones included). That denominator is GNUWorld's quirk, kept: every `+k` client lowers the average a little.
//! - **A client is abnormal** ([`client_state`]) when the first 8 bytes of its nick equal the first 8 of its real name,
//!   or when its score lies outside `average × (1 ± nick_margin)`. A `+k` client (a service) is always normal.
//!
//! Each client is scored once, when the network is calibrated or when it connects later, from the nick it has then:
//! a nick change keeps the score, as in GNUWorld.

use std::collections::BTreeMap;

use rustworld_mesh::{SessionId, State, User};
use tokio::time::Instant;

/// The character frequencies over every nick of a network, and the average score.
#[derive(Debug, Clone, PartialEq)]
pub struct Calibration {
    /// `freq[b]`: how often the byte `b` appears per nick.
    freq: Vec<f64>,
    /// The sum of the scores of the clients without `+k` (GNUWorld's `totalEntropy`).
    pub total_score: f64,
    /// Every client counted, `+k` ones included (`totalNicks`).
    pub total_nicks: usize,
    /// `total_score / total_nicks` (`averageEntropy`); 0 on an empty network.
    pub average: f64,
}

impl Calibration {
    /// The calibration over every user of `net`.
    pub fn from_state(net: &State) -> Calibration {
        Calibration::from_users(net.users.values())
    }

    /// The calibration over `users`.
    pub fn from_users<'a>(users: impl Iterator<Item = &'a User> + Clone) -> Calibration {
        Calibration::from_users_timed(users).0
    }

    /// The calibration over `users`, with how long each of GNUWorld's steps took.
    pub fn from_users_timed<'a>(
        users: impl Iterator<Item = &'a User> + Clone,
    ) -> (Calibration, CalibrationTimes) {
        let step = Instant::now();
        let mut counts = vec![0u64; 256];
        let mut total_nicks = 0usize;
        for user in users.clone() {
            for b in user.nick.bytes() {
                counts[usize::from(b)] += 1;
            }
            total_nicks += 1;
        }
        let counted_ms = step.elapsed().as_millis();
        let step = Instant::now();
        let per = total_nicks as f64;
        let freq = counts
            .iter()
            .map(|&c| {
                if total_nicks == 0 {
                    0.0
                } else {
                    c as f64 / per
                }
            })
            .collect();
        let normalised_ms = step.elapsed().as_millis();
        let step = Instant::now();
        let mut calibration = Calibration {
            freq,
            total_score: 0.0,
            total_nicks,
            average: 0.0,
        };
        calibration.total_score = users
            .filter(|u| !u.umodes.chserv)
            .map(|u| calibration.score(&u.nick))
            .sum();
        if total_nicks > 0 {
            calibration.average = calibration.total_score / per;
        }
        let times = CalibrationTimes {
            counted_ms,
            normalised_ms,
            averaged_ms: step.elapsed().as_millis(),
        };
        (calibration, times)
    }

    /// The frequency of the byte `b` per nick.
    pub fn frequency(&self, b: u8) -> f64 {
        self.freq.get(usize::from(b)).copied().unwrap_or(0.0)
    }

    /// The score of `nick`: the mean frequency of its bytes; 0 for an empty nick.
    pub fn score(&self, nick: &str) -> f64 {
        if nick.is_empty() {
            return 0.0;
        }
        let sum: f64 = nick.bytes().map(|b| self.frequency(b)).sum();
        sum / nick.len() as f64
    }
}

/// How long the steps of a calibration took, in ms: GNUWorld's `calculateEntropy` logs them (`Calculated frequencies
/// in`, `Normalised frequencies in`, `Found entropy in`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CalibrationTimes {
    /// Counting the bytes of every nick.
    pub counted_ms: u128,
    /// Dividing the counts by the number of nicks.
    pub normalised_ms: u128,
    /// Adding up the scores for the average.
    pub averaged_ms: u128,
}

/// A client's score and state (GNUWorld's `clientData`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClientScore {
    /// Its nick's score when it was scored.
    pub score: f64,
    /// Whether it was found normal.
    pub normal: bool,
}

/// The scores by session.
pub type Scores = BTreeMap<SessionId, ClientScore>;

/// The first 8 bytes of `s` (all of it when shorter): what C's `strncmp(a, b, 8)` compares.
fn first8(s: &str) -> &[u8] {
    let b = s.as_bytes();
    &b[..b.len().min(8)]
}

/// Scores `user` against `calibration` with `nick_margin` (see the module documentation).
pub fn client_state(calibration: &Calibration, nick_margin: f64, user: &User) -> ClientScore {
    let score = calibration.score(&user.nick);
    let normal = if user.umodes.chserv {
        true
    } else if first8(&user.nick) == first8(&user.realname) {
        false
    } else {
        let average = calibration.average;
        !(score > average * (1.0 + nick_margin) || score < average * (1.0 - nick_margin))
    };
    ClientScore { score, normal }
}

/// Whether `session` is normal: a client never scored counts as normal (GNUWorld gives its own clients that state and
/// asserts on any other).
pub fn is_normal(scores: &Scores, session: SessionId) -> bool {
    scores.get(&session).is_none_or(|s| s.normal)
}

/// The stored score of `session`; 0 for a client never scored (GNUWorld's `calculateEntropy(iClient*)`).
pub fn score_of(scores: &Scores, session: SessionId) -> f64 {
    scores.get(&session).map_or(0.0, |s| s.score)
}
