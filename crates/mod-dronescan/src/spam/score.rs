//! Scores and repeats: the actor snapshot (GNUWorld's `SpamActor`), the scoring buckets (`spamScoreMap`,
//! `scoreEvent`, `buildScoringKey`) and the repeat tracking of `TEXT_REPEAT` (`repeatTrackMap`). Times are unix
//! seconds, as GNUWorld's `time(0)`.

use std::collections::{BTreeMap, VecDeque};
use std::net::IpAddr;

use rustworld_mesh::{SessionId, User};

use super::graph::{RuleNode, lower};
use crate::flood::join::{numeric_ip, user_ip};

/// Who sent a text, as it was then (GNUWorld's `makeActor`, `dronescan.cc` 2807-2815): a G-line still finds its
/// address after the user has gone, and a KILL finds the user by session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Actor {
    /// The session (GNUWorld's numeric).
    pub session: SessionId,
    /// The nick.
    pub nick: String,
    /// The ident.
    pub user: String,
    /// The real host (the state's, not the one `+x` shows).
    pub host: String,
    /// The address, when the state has one that parses.
    pub ip: Option<IpAddr>,
    /// The address as GNUWorld prints it (`xIP::GetNumericIP`); the state's text when it does not parse.
    pub ip_text: String,
}

impl Actor {
    /// The actor of `user` on `session`.
    pub fn of(session: SessionId, user: &User) -> Actor {
        let ip = user_ip(user);
        Actor {
            session,
            nick: user.nick.clone(),
            user: user.ident.clone(),
            host: user.host.clone(),
            ip,
            ip_text: ip.map_or_else(|| user.ip.clone(), numeric_ip),
        }
    }

    /// The scoring unit of the actor alone (GNUWorld's numeric): its session.
    pub fn numeric(&self) -> String {
        self.session.to_string()
    }
}

/// The channel part of a key: the channel in [`lower`] case, or `privmsg` for none (`dronescan.cc` 3046, 2884).
pub fn scope(channel: Option<&str>) -> String {
    channel.map_or_else(|| "privmsg".to_owned(), lower)
}

/// GNUWorld's `buildScoringKey` (`dronescan.cc` 3040-3050): `<rule id>.<scope>.<unit>`, without the scope when the
/// rule scores globally; the unit is the address text for `points_per = IP`, else the session.
pub fn scoring_key(rule: &RuleNode, actor: &Actor, channel: Option<&str>) -> String {
    let unit = if rule.rule.points_per == "IP" {
        actor.ip_text.clone()
    } else {
        actor.numeric()
    };
    let mut key = format!("{}.", rule.rule.id);
    if !rule.rule.score_globally {
        key.push_str(&scope(channel));
        key.push('.');
    }
    key.push_str(&unit);
    key
}

/// One event's score in a bucket (GNUWorld's `SpamScore`): the times of its occurrences, oldest first, and the last
/// text that scored.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Score {
    /// When each occurrence was scored (unix seconds), oldest first.
    pub occurrences: VecDeque<i64>,
    /// The last text that scored.
    pub last_text: String,
    /// When it scored.
    pub last_text_ts: i64,
}

impl Score {
    /// Drops the occurrences `expiry` seconds old or older at `now` (`dronescan.cc` 2836-2838).
    pub fn evict(&mut self, now: i64, expiry: i64) {
        while self
            .occurrences
            .front()
            .is_some_and(|t| now.saturating_sub(*t) >= expiry)
        {
            self.occurrences.pop_front();
        }
    }

    /// The occurrences younger than `expiry` seconds at `now`, counted from the newest (`dronescan.cc` 3145-3151).
    pub fn in_window(&self, now: i64, expiry: i64) -> i64 {
        let n = self
            .occurrences
            .iter()
            .rev()
            .take_while(|t| now.saturating_sub(**t) < expiry)
            .count();
        i64::try_from(n).unwrap_or(i64::MAX)
    }
}

/// The scoring buckets: by [`scoring_key`], then event id.
pub type Scores = BTreeMap<String, BTreeMap<i32, Score>>;

/// One occurrence of a repeated text: when, and by whom.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Occurrence {
    /// When (unix seconds).
    pub ts: i64,
    /// Who.
    pub actor: Actor,
}

/// The occurrences of one text in one scope (GNUWorld's `RepeatEntry`), oldest first, and when the entry expires.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RepeatEntry {
    /// The occurrences, oldest first.
    pub occurrences: VecDeque<Occurrence>,
    /// When the entry may be dropped (the last occurrence plus the event's `point_expiry`).
    pub expires_at: i64,
}

/// The repeat tracking: by `<event id>\x1f<scope>\x1f[<session>\x1f]<text>` (`dronescan.cc` 2886-2890).
pub type Repeats = BTreeMap<String, RepeatEntry>;

/// The repeat key of `text` (already folded as the event asks) for `event_id` in `channel`, by `actor` unless
/// `crossuser`.
pub fn repeat_key(
    event_id: i32,
    channel: Option<&str>,
    actor: &Actor,
    crossuser: bool,
    text: &str,
) -> String {
    const SEP: char = '\u{1f}';
    let mut key = format!("{event_id}{SEP}{}{SEP}", scope(channel));
    if !crossuser {
        key.push_str(&actor.numeric());
        key.push(SEP);
    }
    key.push_str(text);
    key
}

/// GNUWorld's 60-second sweep (`scheduleRepeatGC`, `dronescan.cc` 1228-1242): drops the repeat entries expired at
/// `now` (`now > expires_at`).
pub fn sweep_repeats(repeats: &mut Repeats, now: i64) {
    repeats.retain(|_, e| now <= e.expires_at);
}
