//! Flood control, after GNUWorld's `ccFloodData`: a sender that is not a known oper is charged points for every
//! message to the pseudo-user ([`MESSAGE_POINTS`], or [`CTCP_POINTS`] for a CTCP). Points reset after [`RESET_TIME_MS`]
//! of quiet; a sender above [`FLOOD_POINTS`] is ignored for [`IGNORE_TIME_MS`].
//!
//! An ignore is kept by this module only (no SILENCE is set on the network): it is keyed by the sender's
//! `*!*ident@host` mask, every message from a matching sender that is not a known oper is dropped before the command
//! gate, and the sender is not told. Opers are exempt so that a flooder sharing an oper's ident@host cannot lock the
//! oper out (and keep them from lifting the ignore). LISTIGNORES lists the ignores and REMIGNORE lifts one; the
//! maintenance timer drops the expired ones.

use std::collections::{BTreeMap, BTreeSet};

use rustworld_core::Ctx;
use rustworld_mesh::{InboundMessage, SessionId, State, User};
use rustworld_util::irc::casefold;
use rustworld_util::mask::{NickUserHost, glob_match};
use tracing::Level;

/// Points per message.
pub const MESSAGE_POINTS: u32 = 4;
/// Points per CTCP request.
pub const CTCP_POINTS: u32 = 5;
/// Points reset when the sender's last message is more than this old (ms).
pub const RESET_TIME_MS: i64 = 5_000;
/// A sender above this many points is ignored.
pub const FLOOD_POINTS: u32 = 20;
/// How long an ignore lasts (ms).
pub const IGNORE_TIME_MS: i64 = 15 * 60 * 1000;

/// The most senders with points kept. Above it, a charge first drops the entries that would reset anyway and then, if
/// that is not enough, the least recently charged ones, so a flood from many sessions cannot grow the table without
/// bound between maintenance runs.
pub const MAX_POINTS: usize = 10_000;

/// The most ignores kept: setting one more lifts the oldest (the one that ends first).
pub const MAX_IGNORES: usize = 10_000;

/// The CTCP quoting character.
const CTCP: char = '\u{1}';

/// A sender's points.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Points {
    points: u32,
    /// When the sender's last message was charged (unix ms).
    last_ms: i64,
    /// The charge order of that message, which breaks ties between charges in the same millisecond.
    seq: u64,
}

/// An ignored mask.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ignore {
    /// The `*!*ident@host` mask, as it was built.
    pub mask: String,
    /// When the ignore ends (unix ms).
    pub expires_ms: i64,
}

/// The points of recent senders and the ignored masks.
///
/// Both tables are bounded ([`MAX_POINTS`], [`MAX_IGNORES`]) and kept with an index in time order, so charging,
/// checking a sender and dropping old entries all take O(log n).
#[derive(Debug, Default)]
pub struct Flood {
    /// Points by sender. Entries are dropped by [`Flood::expire`] once they would reset anyway.
    points: BTreeMap<SessionId, Points>,
    /// The senders of `points`, least recently charged first: (last charged, charge order, sender).
    points_by_time: BTreeSet<(i64, u64, SessionId)>,
    /// The charge order of the next charge.
    seq: u64,
    /// Ignores by casefolded mask. Every ignore is the exact `*!*ident@host` of a sender ([`ignore_mask`]), so a
    /// sender is looked up by its own mask rather than matched against each ignore.
    ignores: BTreeMap<String, Ignore>,
    /// The keys of `ignores`, the one that ends first first: (end, key).
    ignores_by_end: BTreeSet<(i64, String)>,
}

/// The `*!*ident@host` mask an ignore of `user` is kept under.
pub fn ignore_mask(user: &User) -> String {
    NickUserHost {
        nick: "*".to_owned(),
        user: format!("*{}", user.ident),
        host: user.host.clone(),
    }
    .to_string()
}

/// `user` as `nick!ident@host`, to match against ignore masks.
fn prefix(user: &User) -> String {
    format!("{}!{}@{}", user.nick, user.ident, user.host)
}

impl Flood {
    /// Whether the sender of `msg` (as `net` has it) matches an ignore in force at `now`: the ignore of its own
    /// `*!*ident@host`, or, for an unverified ident (`~ident`), the ignore of `*!*ident@host` too, which covers it.
    pub fn ignores(&self, msg: &InboundMessage, net: &State, now: i64) -> bool {
        let Some(user) = net.users.get(&msg.from) else {
            return false;
        };
        let in_force = |ident: &str| {
            let key = casefold(&format!("*!*{ident}@{}", user.host));
            self.ignores.get(&key).is_some_and(|i| i.expires_ms > now)
        };
        in_force(&user.ident) || user.ident.strip_prefix('~').is_some_and(in_force)
    }

    /// Charges `points` to `session` at `now`; when that takes it above [`FLOOD_POINTS`], ignores `mask` until
    /// [`IGNORE_TIME_MS`] from now and returns `true`.
    pub fn charge(&mut self, session: SessionId, mask: &str, points: u32, now: i64) -> bool {
        let seq = self.seq;
        self.seq += 1;
        let mut entry = self.points.get(&session).copied().unwrap_or(Points {
            points: 0,
            last_ms: now,
            seq,
        });
        self.points_by_time
            .remove(&(entry.last_ms, entry.seq, session));
        if now - entry.last_ms > RESET_TIME_MS {
            entry.points = 0;
        }
        entry.points = entry.points.saturating_add(points);
        entry.last_ms = now;
        entry.seq = seq;
        let over = entry.points > FLOOD_POINTS;
        if over {
            // Ignored: the count starts over should the ignore be lifted early.
            self.points.remove(&session);
        } else {
            self.points.insert(session, entry);
            self.points_by_time.insert((now, seq, session));
            if self.points.len() > MAX_POINTS {
                self.prune_points(now);
            }
            self.evict_points(session);
        }
        if over {
            self.set_ignore(mask, now + IGNORE_TIME_MS);
        }
        over
    }

    /// Drops the points that would reset anyway at `now`.
    fn prune_points(&mut self, now: i64) {
        while let Some(&(last_ms, seq, session)) = self.points_by_time.first()
            && now - last_ms > RESET_TIME_MS
        {
            self.points_by_time.remove(&(last_ms, seq, session));
            self.points.remove(&session);
        }
    }

    /// Drops the least recently charged senders other than `keep` until at most [`MAX_POINTS`] are left.
    fn evict_points(&mut self, keep: SessionId) {
        while self.points.len() > MAX_POINTS {
            let Some(&oldest) = self.points_by_time.iter().find(|(_, _, s)| *s != keep) else {
                return;
            };
            self.points_by_time.remove(&oldest);
            self.points.remove(&oldest.2);
        }
    }

    /// Ignores `mask` until `expires_ms`, replacing an ignore of the same mask (any case); past [`MAX_IGNORES`] the
    /// ignore that ends first is lifted.
    fn set_ignore(&mut self, mask: &str, expires_ms: i64) {
        let key = casefold(mask);
        self.remove(&key);
        self.ignores_by_end.insert((expires_ms, key.clone()));
        self.ignores.insert(
            key,
            Ignore {
                mask: mask.to_owned(),
                expires_ms,
            },
        );
        while self.ignores.len() > MAX_IGNORES {
            let Some((_, oldest)) = self.ignores_by_end.pop_first() else {
                break;
            };
            self.ignores.remove(&oldest);
        }
    }

    /// Charges the sender of `msg` (a sender the gate found to be no known oper, or an oper sending a command that
    /// needs an IRC operator without being one) for it at `now`; an ignore that follows is logged to the module's log
    /// target (`Added <nick!ident@host> to my ignore list`, then the flood notice), with a warning for every user on `net` it matches who is an oper
    /// (as `oper_of` names them: `(oper account, nick)`), since opers are exempt from it. The sender is not told.
    pub fn charge_message<'o>(
        &mut self,
        ctx: &Ctx,
        msg: &InboundMessage,
        net: &State,
        now: i64,
        oper_of: impl Fn(&User) -> Option<&'o str>,
    ) {
        let Some(user) = net.users.get(&msg.from) else {
            return;
        };
        let ctcp = msg.text.starts_with(CTCP);
        let points = if ctcp { CTCP_POINTS } else { MESSAGE_POINTS };
        let mask = ignore_mask(user);
        if !self.charge(msg.from, &mask, points, now) {
            return;
        }
        crate::metrics::flood_ignore(ctx);
        // GNUWorld's two lines: the ignore itself, then the flood notice.
        let added = format!("Added {} to my ignore list", prefix(user));
        ctx.log_event(Level::INFO, None, &added);
        // GNUWorld's two texts: ccontrol.cc:1019 for a CTCP, ccontrol.cc:4017 (no closing bracket) for a message.
        let line = if ctcp {
            format!("[FLOOD MESSAGE]: {} has been ignored", user.nick)
        } else {
            format!("[FLOOD MESSAGE: {} has been ignored", user.nick)
        };
        ctx.log_event(Level::INFO, None, &line);
        for other in net.users.values() {
            if let Some(account) = oper_of(other)
                && glob_match(&mask, &prefix(other))
            {
                let line = format!(
                    "WARNING: ignore {mask} matches oper {} ({account}), who is exempt from it",
                    other.nick
                );
                ctx.log_event(Level::WARN, None, &line);
            }
        }
    }

    /// The ignores in force at `now`, by mask.
    pub fn list(&self, now: i64) -> Vec<&Ignore> {
        self.ignores
            .values()
            .filter(|i| i.expires_ms > now)
            .collect()
    }

    /// Lifts the ignore of `mask` (any case); `false` if there is none.
    pub fn remove(&mut self, mask: &str) -> bool {
        let key = casefold(mask);
        match self.ignores.remove(&key) {
            Some(old) => {
                self.ignores_by_end.remove(&(old.expires_ms, key));
                true
            }
            None => false,
        }
    }

    /// Drops the ignores that ended by `now` and the points that would reset anyway; returns how many ignores ended.
    pub fn expire(&mut self, now: i64) -> usize {
        self.prune_points(now);
        let mut ended = 0;
        while let Some((expires_ms, _)) = self.ignores_by_end.first()
            && *expires_ms <= now
        {
            if let Some((_, key)) = self.ignores_by_end.pop_first() {
                self.ignores.remove(&key);
                ended += 1;
            }
        }
        ended
    }

    /// Puts an ignore in place directly, for tests elsewhere in the crate.
    #[cfg(test)]
    pub(crate) fn insert(&mut self, mask: &str, expires_ms: i64) {
        self.set_ignore(mask, expires_ms);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use rustworld_mesh::testkit::StateBuilder;
    use rustworld_mesh::{InboundTarget, MessageId, MsgKind};

    use super::*;

    const S: SessionId = SessionId(7);
    const MASK: &str = "*!*m@m.example";

    fn net() -> State {
        StateBuilder::new()
            .user(7, "mallory", "m", "m.example", "10.0.0.7")
            .user(8, "other", "o", "o.example", "10.0.0.8")
            .build()
    }

    fn msg(from: u128) -> InboundMessage {
        InboundMessage {
            id: MessageId(1),
            from: SessionId(from),
            from_nick: "x".to_owned(),
            from_account: None,
            secure: false,
            target: InboundTarget::Pseudo(SessionId(99)),
            kind: MsgKind::Privmsg,
            text: "hi".to_owned(),
            seen_by: Vec::new(),
        }
    }

    #[test]
    fn the_mask_is_star_bang_star_ident_at_host() {
        let net = net();
        assert_eq!(ignore_mask(&net.users[&S]), MASK);
    }

    #[test]
    fn above_twenty_points_ignores() {
        let mut f = Flood::default();
        // Five messages make 20 points: not yet above the limit.
        for i in 0..5 {
            assert!(!f.charge(S, MASK, MESSAGE_POINTS, 1_000 + i));
        }
        assert!(f.list(1_005).is_empty());
        assert!(f.charge(S, MASK, MESSAGE_POINTS, 1_005));
        assert_eq!(
            f.list(1_005),
            [&Ignore {
                mask: MASK.to_owned(),
                expires_ms: 1_005 + IGNORE_TIME_MS,
            }]
        );
    }

    #[test]
    fn ctcp_points_count_more() {
        let mut f = Flood::default();
        // 4 CTCPs are 20 points, the fifth goes above.
        for i in 0..4 {
            assert!(!f.charge(S, MASK, CTCP_POINTS, i));
        }
        assert!(f.charge(S, MASK, CTCP_POINTS, 4));
    }

    #[test]
    fn points_reset_after_five_quiet_seconds() {
        let mut f = Flood::default();
        for i in 0..5 {
            f.charge(S, MASK, MESSAGE_POINTS, i * 1_000);
        }
        // Exactly 5 s later the points still count; more than 5 s later they start over.
        assert!(f.charge(S, MASK, MESSAGE_POINTS, 4_000 + RESET_TIME_MS));
        let mut f = Flood::default();
        for i in 0..5 {
            f.charge(S, MASK, MESSAGE_POINTS, i * 1_000);
        }
        assert!(!f.charge(S, MASK, MESSAGE_POINTS, 4_001 + RESET_TIME_MS));
    }

    #[test]
    fn an_ignore_matches_the_sender_until_it_expires() {
        let net = net();
        let mut f = Flood::default();
        f.insert(MASK, 10_000);
        assert!(f.ignores(&msg(7), &net, 9_999));
        assert!(!f.ignores(&msg(8), &net, 9_999));
        assert!(!f.ignores(&msg(7), &net, 10_000));
        assert!(f.list(10_000).is_empty());
        // Expiry drops it, and reports it.
        assert_eq!(f.expire(9_999), 0);
        assert_eq!(f.expire(10_000), 1);
        assert_eq!(f.expire(10_000), 0);
    }

    #[test]
    fn expire_drops_stale_points() {
        let mut f = Flood::default();
        f.charge(S, MASK, MESSAGE_POINTS, 0);
        f.expire(RESET_TIME_MS);
        assert_eq!(f.points.len(), 1);
        f.expire(RESET_TIME_MS + 1);
        assert!(f.points.is_empty());
    }

    #[test]
    fn charge_prunes_idle_points_past_ten_thousand_senders() {
        let mut f = Flood::default();
        for i in 0..=MAX_POINTS {
            f.charge(SessionId(1_000 + i as u128), MASK, MESSAGE_POINTS, 0);
        }
        // Every entry was charged within the last 5 s, so the least recently charged one made room.
        assert_eq!(f.points.len(), MAX_POINTS);
        assert!(!f.points.contains_key(&SessionId(1_000)));
        assert!(
            f.points
                .contains_key(&SessionId(1_000 + MAX_POINTS as u128))
        );
        // A charge more than 5 s later drops the idle ones and keeps the sender just charged.
        f.charge(S, MASK, MESSAGE_POINTS, RESET_TIME_MS + 1);
        assert_eq!(f.points.len(), 1);
        assert!(f.points.contains_key(&S));
        // Below the limit, idle entries wait for the maintenance timer.
        f.charge(SessionId(2), MASK, MESSAGE_POINTS, 10 * RESET_TIME_MS);
        assert_eq!(f.points.len(), 2);
    }

    #[test]
    fn the_least_recently_charged_sender_makes_room() {
        let mut f = Flood::default();
        for i in 0..MAX_POINTS {
            f.charge(SessionId(1_000 + i as u128), MASK, MESSAGE_POINTS, 0);
        }
        // Sender 1000 is charged again: now sender 1001 is the least recent, and goes for the next newcomer.
        f.charge(SessionId(1_000), MASK, MESSAGE_POINTS, 1);
        f.charge(SessionId(1), MASK, MESSAGE_POINTS, 2);
        assert_eq!(f.points.len(), MAX_POINTS);
        assert!(f.points.contains_key(&SessionId(1_000)));
        assert!(!f.points.contains_key(&SessionId(1_001)));
        assert!(f.points.contains_key(&SessionId(1)));
    }

    #[test]
    fn ignores_are_capped_and_the_oldest_goes() {
        let mut f = Flood::default();
        for i in 0..=MAX_IGNORES as i64 {
            f.insert(&format!("*!*u{i}@h{i}.example"), 1_000_000 + i);
        }
        assert_eq!(f.list(0).len(), MAX_IGNORES);
        assert!(!f.remove("*!*u0@h0.example"));
        assert!(f.remove("*!*u1@h1.example"));
        // Re-setting an ignore replaces it rather than adding a second.
        f.insert("*!*u2@h2.example", 5_000_000);
        f.insert("*!*U2@H2.example", 6_000_000);
        assert_eq!(f.list(0).len(), MAX_IGNORES - 1);
        assert_eq!(f.expire(5_500_000), MAX_IGNORES - 2);
        assert_eq!(f.list(0).len(), 1);
    }

    #[test]
    fn an_ignore_matches_its_own_ident_and_host_only() {
        let net = StateBuilder::new()
            .user(7, "mallory", "m", "m.example", "10.0.0.7")
            .user(8, "tilde", "~m", "m.example", "10.0.0.8")
            .user(9, "other", "mm", "m.example", "10.0.0.9")
            .user(10, "upper", "M", "M.EXAMPLE", "10.0.0.10")
            .build();
        let mut f = Flood::default();
        f.insert(MASK, 10_000);
        assert!(f.ignores(&msg(7), &net, 0));
        // `*!*m@` covers the unverified `~m` too, as the glob does.
        assert!(f.ignores(&msg(8), &net, 0));
        assert!(!f.ignores(&msg(9), &net, 0));
        assert!(f.ignores(&msg(10), &net, 0));
        let mut f = Flood::default();
        f.insert("*!*~m@m.example", 10_000);
        assert!(!f.ignores(&msg(7), &net, 0));
        assert!(f.ignores(&msg(8), &net, 0));
    }

    #[test]
    fn remove_is_case_insensitive() {
        let mut f = Flood::default();
        f.insert(MASK, 10_000);
        assert!(!f.remove("*!*x@m.example"));
        assert!(f.remove("*!*M@M.EXAMPLE"));
        assert!(f.list(0).is_empty());
    }
}
