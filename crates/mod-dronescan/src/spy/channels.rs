//! Spies in channels: joins now and later, parts, kicks, the second spy and the retry of channels without a primary
//! (GNUWorld's `doSpyClientJoin`, `scheduleSpyClientJoin`, `cancelPendingJoinTimers`,
//! `removeSpyClientFromChannelTracking`, `partSpyClientFromChannel`, `OnNetworkKick`, `checkSecondSpyJoins`,
//! `checkMissingSpyJoins` and the spy half of `BurstChannels`).
//!
//! A join goes to a channel that exists only: GNUWorld's `xServer::JoinChannel` for one of its clients refuses a
//! channel that does not exist (`server.cc` 2817-2821) but `doSpyClientJoin` records the spy as covering it anyway,
//! so the channel is never retried; here nothing is recorded and the retry sweep tries again. The same holds for a
//! second spy (`dronescan.cc` 4235-4240).
//!
//! A join is recorded when it is asked, and the network may still refuse it (a full action queue, a ban in a
//! `forcejoin` channel without `channel.join` in the grant, an ircu3 refusal). So a join the core did not take is
//! dropped at once ([`Spies::join_failed`]), and the minute's sweep drops a spy recorded in a channel whose members
//! it is not among [`JOIN_GRACE_MS`] after it was put there ([`Spies::drop_absent`]); the retry then joins the
//! channel again. GNUWorld's joins are synchronous and cannot fail this way.

use rustworld_util::irc::casefold;

use super::{Effect, KickTrack, PendingJoin, Spies, World};
use crate::spam::graph::lower;

/// How long a channel without a primary waits between retries (GNUWorld's `spyJoinRetryIntervalSec`,
/// `dronescan.cc` 4254).
pub const RETRY_INTERVAL_SECS: i64 = 300;

/// The window in which two kicks stop a channel (`dronescan.cc` 892).
pub const KICK_WINDOW_SECS: i64 = 86_400;

/// How long a spy recorded in a channel may take to appear among its members.
pub const JOIN_GRACE_MS: u64 = 60_000;

impl Spies {
    /// GNUWorld's `doSpyClientJoin` (`dronescan.cc` 3996-4036): the best spy joins `channel` now, unless the channel
    /// is stopped, no longer monitored or enabled, or has a primary on the network already.
    pub fn do_join(&mut self, w: &World<'_>, channel: &str, forcejoin: bool) {
        let key = lower(channel);
        if self.stopped.contains(&key) {
            return;
        }
        if !w.monitored.get(&key).is_some_and(|c| c.enabled) {
            return;
        }
        if self
            .active
            .get(&key)
            .is_some_and(|id| self.live.contains_key(id))
        {
            return;
        }
        let Some(id) = self.select(w, channel, forcejoin, false, None) else {
            let text = format!(
                "[SpyClient] No available spy client for {channel} ({}).",
                self.diagnostic
            );
            self.console(text);
            return;
        };
        let Some(session) = self.live.get(&id).map(|l| l.session) else {
            return;
        };
        if self.covers.get(&id).is_some_and(|c| c.contains(&key)) {
            return;
        }
        if !self.join(w, session, &key) {
            return;
        }
        self.active.insert(key.clone(), id);
        self.joined.insert((id, key.clone()), w.now_ms);
        self.covers.entry(id).or_default().insert(key);
    }

    /// Spy `id` no longer covers the channel `key`, without a cooldown or a replacement; a primary promotes the
    /// second spy.
    fn drop_role(&mut self, id: i32, key: &str) {
        self.joined.remove(&(id, key.to_owned()));
        if let Some(chans) = self.covers.get_mut(&id) {
            chans.remove(key);
            if chans.is_empty() {
                self.covers.remove(&id);
            }
        }
        if self.active.get(key) == Some(&id) {
            self.active.remove(key);
            if let Some(promoted) = self.second.remove(key) {
                self.active.insert(key.to_owned(), promoted);
            }
        } else if self.second.get(key) == Some(&id) {
            self.second.remove(key);
        }
    }

    /// The core did not take the join of `channel` by the spy `session`: it no longer covers it, and the retry sweep
    /// tries again.
    pub fn join_failed(&mut self, session: rustworld_mesh::SessionId, channel: &str) {
        if let Some(id) = self.id_of(session) {
            self.drop_role(id, &lower(channel));
        }
    }

    /// Drops every primary or second spy that is not among its channel's members [`JOIN_GRACE_MS`] after it was put
    /// there (see the module documentation).
    pub fn drop_absent(&mut self, w: &World<'_>) {
        let roles: Vec<(String, i32)> = self
            .active
            .iter()
            .chain(self.second.iter())
            .map(|(k, id)| (k.clone(), *id))
            .collect();
        for (key, id) in roles {
            let Some(session) = self.live.get(&id).map(|l| l.session) else {
                continue;
            };
            let since = self.joined.get(&(id, key.clone())).copied().unwrap_or(0);
            if w.now_ms < since.saturating_add(JOIN_GRACE_MS) {
                continue;
            }
            let member = w
                .net
                .channels
                .get(&casefold(&key))
                .is_some_and(|c| c.members.contains_key(&session));
            if !member {
                self.drop_role(id, &key);
            }
        }
    }

    /// `session` joins the channel `key` when it exists (GNUWorld's `xServer::JoinChannel` for a client: nothing for
    /// a channel that does not exist, nothing sent for one it is in); whether it is in it now.
    pub(crate) fn join(
        &mut self,
        w: &World<'_>,
        session: rustworld_mesh::SessionId,
        key: &str,
    ) -> bool {
        let Some(channel) = w.net.channels.get(&casefold(key)) else {
            return false;
        };
        if !channel.members.contains_key(&session) {
            self.emit(Effect::Join {
                session,
                channel: channel.name.clone(),
            });
        }
        true
    }

    /// GNUWorld's `scheduleSpyClientJoin` (`dronescan.cc` 4041-4063): a join of `channel` after a random delay in
    /// `[min, max]` seconds, unless the channel is stopped.
    pub fn schedule_join(
        &mut self,
        w: &World<'_>,
        channel: &str,
        forcejoin: bool,
        min: u64,
        max: u64,
    ) {
        let key = lower(channel);
        if self.stopped.contains(&key) {
            return;
        }
        let delay = self.draw(min, max);
        self.joins.push(PendingJoin {
            due_ms: w.now_ms.saturating_add(delay.saturating_mul(1000)),
            channel: key,
            forcejoin,
        });
    }

    /// GNUWorld's `cancelPendingJoinTimers` (`dronescan.cc` 4066-4077).
    pub fn cancel_joins(&mut self, channel: &str) {
        let key = lower(channel);
        self.joins.retain(|j| j.channel != key);
    }

    /// The rejoin cooldown's range (GNUWorld's `randRejoinMinSec` and `randRejoinMaxSec`), in seconds.
    fn rejoin_range(w: &World<'_>) -> (u64, u64) {
        (
            w.config.rand_rejoin_min.as_secs(),
            w.config.rand_rejoin_max.as_secs(),
        )
    }

    /// GNUWorld's `removeSpyClientFromChannelTracking` (`dronescan.cc` 3696-3753): spy `id` no longer covers the
    /// channel `key`. A primary leaving promotes the second spy; otherwise the spy cools down for the channel and, for
    /// a primary with `replace`, a replacement join is scheduled. Whether a second spy was promoted.
    pub fn untrack(
        &mut self,
        w: &World<'_>,
        id: i32,
        key: &str,
        replace: bool,
        forcejoin: bool,
    ) -> bool {
        self.joined.remove(&(id, key.to_owned()));
        if let Some(chans) = self.covers.get_mut(&id) {
            chans.remove(key);
            if chans.is_empty() {
                self.covers.remove(&id);
            }
        }
        let primary = self.active.get(key) == Some(&id);
        let second = !primary && self.second.get(key) == Some(&id);
        if primary {
            self.active.remove(key);
        } else if second {
            self.second.remove(key);
        } else {
            return false;
        }
        if primary && let Some(promoted) = self.second.remove(key) {
            self.active.insert(key.to_owned(), promoted);
            return true;
        }
        let (min, max) = Self::rejoin_range(w);
        let delay = i64::try_from(self.draw(min, max)).unwrap_or(i64::MAX);
        self.cooldowns
            .insert((id, key.to_owned()), w.now_secs().saturating_add(delay));
        if primary && replace {
            self.schedule_join(w, key, forcejoin, min, max);
        }
        false
    }

    /// GNUWorld's `partSpyClientFromChannel` (`dronescan.cc` 3756-3770): spy `id` parts `channel` (if it is in it)
    /// and stops covering it, with no replacement.
    pub fn part(&mut self, w: &World<'_>, id: i32, channel: &str) {
        let Some(session) = self.live.get(&id).map(|l| l.session) else {
            return;
        };
        let key = lower(channel);
        if let Some(c) = w.net.channels.get(&casefold(&key))
            && c.members.contains_key(&session)
        {
            self.emit(Effect::Part {
                session,
                channel: c.name.clone(),
            });
        }
        self.untrack(w, id, &key, false, false);
    }

    /// A monitored channel stops being watched (SPAM CHAN DEL, DISABLE, SET enabled 0; `SPAMCommand.cc` 2096-2099):
    /// its primary parts and its pending joins are cancelled.
    pub fn stop_watching(&mut self, w: &World<'_>, channel: &str) {
        let key = lower(channel);
        if let Some(id) = self.active.get(&key).copied() {
            self.part(w, id, &key);
        }
        self.cancel_joins(&key);
    }

    /// A monitored channel starts being watched by a spy (SPAM CHAN ADD, ENABLE, SET enabled 1; `SPAMCommand.cc`
    /// 2063-2067): a join in the next five minutes, or GNUWorld's warning when no spy would do now.
    pub fn start_watching(
        &mut self,
        w: &World<'_>,
        channel: &str,
        forcejoin: bool,
    ) -> Option<String> {
        if self.select(w, channel, forcejoin, false, None).is_some() {
            self.schedule_join(w, channel, forcejoin, 0, 300);
            None
        } else {
            Some(format!("Warning: no available spy client for {channel}."))
        }
    }

    /// GNUWorld's `OnNetworkKick` for a spy (`dronescan.cc` 864-929): `session` was kicked from `channel` by
    /// `kicker` (`None`: a server) with `reason`. Nothing when `session` is no spy.
    pub fn kicked(
        &mut self,
        w: &World<'_>,
        channel: &str,
        session: rustworld_mesh::SessionId,
        kicker: Option<&str>,
        reason: &str,
    ) {
        let Some(id) = self.id_of(session) else {
            return;
        };
        let key = lower(channel);
        let forcejoin = w.monitored.get(&key).is_some_and(|c| c.forcejoin);
        let promoted = self.untrack(w, id, &key, false, forcejoin);
        let nick = w
            .net
            .users
            .get(&session)
            .map(|u| u.nick.clone())
            .or_else(|| self.live.get(&id).map(|l| l.nick.clone()))
            .unwrap_or_default();
        let kicker = kicker.unwrap_or("<server>");
        self.console(format!(
            "[SpyClient] {nick} was kicked from {channel} by {kicker} ({reason})."
        ));
        let now = w.now_secs();
        let track = self.kicks.entry(key.clone()).or_default();
        if track.count == 0 || now - track.first > KICK_WINDOW_SECS {
            *track = KickTrack {
                count: 1,
                first: now,
            };
        } else {
            track.count += 1;
        }
        let count = track.count;
        if count >= 2 {
            self.stopped.insert(key.clone());
            if promoted && let Some(primary) = self.active.get(&key).copied() {
                self.part(w, primary, channel);
            }
            self.console(format!(
                "[SpyClient] Stopping monitoring of {channel} after {count} spy client kicks in 24h."
            ));
            return;
        }
        if promoted {
            return;
        }
        if self.select(w, channel, forcejoin, false, None).is_some() {
            self.schedule_join(w, channel, forcejoin, 300, 1500);
        } else {
            let text = format!(
                "[SpyClient] No available spy client to replace {nick} in {channel} ({}).",
                self.diagnostic
            );
            self.console(text);
        }
    }

    /// GNUWorld's `checkSecondSpyJoins` (`dronescan.cc` 4198-4241), every minute: a channel with a primary and no
    /// second spy gets an idle one once per interval (the channel's minutes, else `second_spy_join_interval`; zero:
    /// never). A channel never tried is tried at once.
    pub fn check_second_joins(&mut self, w: &World<'_>) {
        let now = w.now_secs();
        let default_secs =
            i64::try_from(w.config.second_spy_join_interval.as_secs()).unwrap_or(i64::MAX);
        for (key, mc) in w.monitored {
            if !mc.enabled || mc.joinasservice || self.stopped.contains(key) {
                continue;
            }
            let Some(primary) = self.active.get(key).copied() else {
                continue;
            };
            if self.second.contains_key(key) {
                continue;
            }
            let interval = mc
                .second_spy_join_interval_min
                .filter(|m| *m >= 0)
                .map_or(default_secs, |m| i64::from(m).saturating_mul(60));
            if interval <= 0 {
                continue;
            }
            let last = self.second_last.entry(key.clone()).or_insert(0);
            if now - *last < interval {
                continue;
            }
            *last = now;
            let Some(id) = self.select(w, &mc.name, false, true, Some(primary)) else {
                continue;
            };
            let Some(session) = self.live.get(&id).map(|l| l.session) else {
                continue;
            };
            if !self.join(w, session, key) {
                continue;
            }
            self.second.insert(key.clone(), id);
            self.joined.insert((id, key.clone()), w.now_ms);
            self.covers.entry(id).or_default().insert(key.clone());
        }
    }

    /// GNUWorld's `checkMissingSpyJoins` (`dronescan.cc` 4253-4278), every minute: an enabled channel that is not
    /// `joinasservice` and has no primary on the network gets a join now, at most once per
    /// [`RETRY_INTERVAL_SECS`].
    pub fn check_missing_joins(&mut self, w: &World<'_>) {
        let now = w.now_secs();
        for (key, mc) in w.monitored {
            if !mc.enabled || mc.joinasservice || self.stopped.contains(key) {
                continue;
            }
            if self
                .active
                .get(key)
                .is_some_and(|id| self.live.contains_key(id))
            {
                continue;
            }
            let last = self.retry_last.entry(key.clone()).or_insert(0);
            if now - *last < RETRY_INTERVAL_SECS {
                continue;
            }
            *last = now;
            self.do_join(w, &mc.name, mc.forcejoin);
        }
    }

    /// The spy half of GNUWorld's `BurstChannels` (`dronescan.cc` 404-420): each enabled monitored channel that is
    /// not `joinasservice` gets a join within ten seconds, or GNUWorld's line when no spy would do.
    pub fn burst(&mut self, w: &World<'_>) {
        self.burst_pending = false;
        for (key, mc) in w.monitored {
            if !mc.enabled || mc.joinasservice {
                continue;
            }
            // A channel whose primary is on the network already (carried over a hot upgrade) needs no join.
            if self
                .active
                .get(key)
                .is_some_and(|id| self.live.contains_key(id))
            {
                continue;
            }
            if self
                .select(w, &mc.name, mc.forcejoin, false, None)
                .is_some()
            {
                self.schedule_join(w, &mc.name, mc.forcejoin, 0, 10);
            } else {
                let text = format!(
                    "[SpyClient] No available spy client for {} at burst ({}).",
                    mc.name, self.diagnostic
                );
                self.console(text);
            }
        }
    }
}
