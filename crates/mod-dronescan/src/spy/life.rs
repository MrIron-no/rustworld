//! The life of a spy: introduced through the core's user pool, landed, its personal quit and return, retired when it
//! leaves the network, detached when disabled or deleted, and the resync after REHASH (GNUWorld's
//! `introduceSpyClient`, `introduceAllSpyClients`, `detachSpyClient`, `scheduleSpyClientPersonalQuit`,
//! `handleSpyClientPersonalQuit`, `retireAndReplaceSpyClient`, `quitAllSpyClientsForShutdown` and
//! `resyncSpyClients`).
//!
//! GNUWorld introduces and quits a client synchronously; here both go through the core, so a spy is *spawning* until
//! it lands and *leaving* until it is gone:
//!
//! - a nick that is taken (in the state, or asked for by another spy now) takes a random suffix from 1 to 99, at most
//!   200 tries, as GNUWorld; a nick the network refuses all the same is asked again with a suffix, up to three times;
//! - a personal quit retires the spy at once (its channels are replaced) and introduces it again once the network
//!   reports it gone, the nick being free only then (GNUWorld introduces it again on the next tick);
//! - a spy killed, G-lined, collided or split off is retired and introduced again ([`GoneReason`] any but the
//!   module's own quit) after a backoff ([`RETURN_FIRST`] seconds, doubled per repeat within [`RETURN_WINDOW`], at
//!   most [`RETURN_MAX`]); after a split the link is down and the introduce waits for `Ready`.
//!
//! [`GoneReason`]: rustworld_core::GoneReason

use std::collections::BTreeSet;
use std::net::IpAddr;

use rustworld_core::{SpawnError, UserSpec};
use rustworld_mesh::SessionId;
use rustworld_util::irc::casefold;

use super::{DISABLED_REASON, Effect, Leaving, Live, Spawning, Spies, World};
use crate::store::spies::SpyClient;

/// How many suffixes are tried for a taken nick (`dronescan.cc` 3592).
pub const NICK_TRIES: u32 = 200;

/// How many times a nick the network refuses is asked again with a suffix.
pub const NICK_REFUSALS: u32 = 3;

/// The first wait of a spy gone unasked before it comes back (seconds).
pub const RETURN_FIRST: u64 = 10;

/// A spy gone unasked again within this many seconds of the last time waits twice as long.
pub const RETURN_WINDOW: i64 = 300;

/// The longest wait of a spy gone unasked (seconds).
pub const RETURN_MAX: u64 = 300;

/// The core's refusal reason for a pool user still pending at a hot upgrade (rustworld-core's
/// `POOL_HANDOVER_REASON`, docs/modules.md "Hot upgrade").
pub const HOT_UPGRADE: &str = "hot upgrade";

/// The address of a spy's stored `ip` (GNUWorld's `ipmask_parse`, a `/bits` suffix ignored); `None` for one that is
/// no address (GNUWorld then shows `0.0.0.0`).
fn spy_ip(text: &str) -> Option<IpAddr> {
    let addr = text.split('/').next().unwrap_or_default();
    addr.parse().ok()
}

impl Spies {
    /// Whether `nick` is taken: by a user in the state, or by a spy asked for and not landed.
    fn nick_taken(&self, w: &World<'_>, nick: &str) -> bool {
        let key = casefold(nick);
        w.net.users.values().any(|u| casefold(&u.nick) == key)
            || self.spawning.values().any(|s| casefold(&s.nick) == key)
    }

    /// Whether spy `id` is on the network, on its way or leaving.
    fn present(&self, id: i32) -> bool {
        self.live.contains_key(&id)
            || self.spawning.values().any(|s| s.id == id)
            || self.leaving.values().any(|l| l.id == id)
    }

    /// GNUWorld's `introduceSpyClient` (`dronescan.cc` 3565-3667): asks the core for spy `spy` unless it is disabled
    /// or already present; `suffix` forces a suffixed nick (after a refusal). A spy leaving is marked to come back.
    pub fn introduce(&mut self, w: &World<'_>, spy: &SpyClient, suffix: bool, refusals: u32) {
        if !spy.enabled {
            return;
        }
        if let Some(leaving) = self.leaving.values_mut().find(|l| l.id == spy.id) {
            leaving.reintroduce = true;
            return;
        }
        if self.present(spy.id) {
            return;
        }
        let mut nick = spy.nick.clone();
        if suffix || self.nick_taken(w, &nick) {
            // Another enabled spy that is not on the network and whose nick is free only silences the line
            // (dronescan.cc 3576-3589, 3605-3607).
            let other_free = w.tables.spy_clients.iter().any(|o| {
                o.id != spy.id && o.enabled && !self.present(o.id) && !self.nick_taken(w, &o.nick)
            });
            // GNUWorld gives up once 200 suffixes were drawn, even when the last one was free (dronescan.cc 3592-3604).
            let mut tries = 0;
            while ((tries == 0 && suffix) || self.nick_taken(w, &nick)) && tries < NICK_TRIES {
                nick = format!("{}{}", spy.nick, self.draw(1, 99));
                tries += 1;
            }
            if tries >= NICK_TRIES {
                self.console(format!(
                    "[SpyClient] Could not find a free nick for spy client id {} ({}) after 200 attempts.",
                    spy.id, spy.nick
                ));
                return;
            }
            if !other_free {
                self.console(format!(
                    "[SpyClient] Nick collision for {} - using {nick} instead.",
                    spy.nick
                ));
            }
        }
        // An address that does not parse is GNUWorld's AAAAAA, 0.0.0.0 (dronescan.cc 3615-3622), the address ircu3
        // takes for unknown (`ip_text`).
        let ip = spy_ip(&spy.ip).unwrap_or_else(|| {
            self.emit(Effect::Log(format!(
                "spy client {}: {:?} is no IP address; introduced as 0.0.0.0",
                spy.id, spy.ip
            )));
            IpAddr::from([0, 0, 0, 0])
        });
        let tag = self.next_tag;
        self.next_tag += 1;
        self.spawning.insert(
            tag,
            Spawning {
                id: spy.id,
                nick: nick.clone(),
                refusals,
            },
        );
        self.emit(Effect::Spawn(UserSpec {
            tag,
            nick,
            ident: spy.ident.clone(),
            host: spy.host.clone(),
            ip: Some(ip),
            realname: spy.realname.clone(),
            umodes: spy.modes.clone(),
            account: spy.account().map(str::to_owned),
            // GNUWorld's spies are plain clients, without TLS.
            tls: false,
        }));
    }

    /// GNUWorld's `introduceAllSpyClients` (`dronescan.cc` 3670-3681): every enabled spy not present, by id.
    pub fn introduce_all(&mut self, w: &World<'_>) {
        for spy in &w.tables.spy_clients {
            self.introduce(w, spy, false, 0);
        }
    }

    /// The link is up (GNUWorld's `BurstChannels`): every enabled spy is introduced; the channels are scheduled once
    /// they have all landed or been refused.
    ///
    /// A spy carried over a hot upgrade that is no longer in the table, or disabled, is detached first, as REHASH's
    /// resync would, and a carried channel no longer watched by a spy (deleted, disabled or made `joinasservice`
    /// meanwhile) is left: its spies part and its pending joins are cancelled. Without a handover both lists are
    /// empty.
    pub fn ready(&mut self, w: &World<'_>) {
        let stale: Vec<i32> = self
            .live
            .keys()
            .copied()
            .filter(|id| !w.spy(*id).is_some_and(|s| s.enabled))
            .collect();
        for id in stale {
            self.detach(w, id);
            self.console(format!(
                "[SpyClient] Detached spy client id {id} (removed or disabled in DB)."
            ));
        }
        let unwatched: BTreeSet<String> = self
            .active
            .keys()
            .chain(self.second.keys())
            .chain(self.joins.iter().map(|j| &j.channel))
            .filter(|k| {
                !w.monitored
                    .get(*k)
                    .is_some_and(|c| c.enabled && !c.joinasservice)
            })
            .cloned()
            .collect();
        for key in unwatched {
            if let Some(id) = self.second.get(&key).copied() {
                self.part(w, id, &key);
            }
            self.stop_watching(w, &key);
        }
        self.introduce_all(w);
        self.burst_pending = true;
        self.settle(w);
    }

    /// Runs the burst's channel scheduling once no spy is on its way.
    fn settle(&mut self, w: &World<'_>) {
        if self.burst_pending && self.spawning.is_empty() {
            self.burst(w);
        }
    }

    /// The core could not take the introduce of `tag` (`Ctx::spawn_users` failed with `why`): logged, and said in
    /// the console when the grant has no room left or the spy is invalid (port-only: GNUWorld's introduce cannot fail
    /// this way).
    pub fn spawn_failed(&mut self, w: &World<'_>, tag: u64, why: &SpawnError) {
        if let Some(s) = self.spawning.remove(&tag) {
            self.emit(Effect::Log(format!(
                "spy client {} ({}) not introduced: {why}",
                s.id, s.nick
            )));
            match why {
                SpawnError::TooMany { .. } => self.console(format!(
                    "[SpyClient] Spy client id {} ({}) not introduced: the grant's max_pseudo_users has no room left.",
                    s.id, s.nick
                )),
                SpawnError::Invalid(reason) => self.console(format!(
                    "[SpyClient] Spy client id {} ({}) not introduced: {reason}.",
                    s.id, s.nick
                )),
                _ => {}
            }
        }
        self.settle(w);
    }

    /// The spy of `tag` landed as `session`: it joins the console channel (with `spy_clients_join_console`) and
    /// `spy_clients_channel`, and its personal quit is armed (`dronescan.cc` 3646-3662). One the module no longer
    /// knows of (a stale tag), or disabled meanwhile, is quit.
    ///
    /// After a hot upgrade the core announces each carried spy this way (with the tag it had): one the restored
    /// bookkeeping has on the network is kept as it is, and one whose quit was asked before the upgrade is quit again,
    /// as that quit may have gone with the old process.
    pub fn landed(&mut self, w: &World<'_>, tag: u64, session: SessionId) {
        let Some(s) = self.spawning.remove(&tag) else {
            if let Some(leaving) = self.leaving.get(&session).copied() {
                // A personal quit's reason is random; a detached spy's is GNUWorld's `Spy client disabled`.
                let reason = if leaving.reintroduce {
                    self.quit_reason()
                } else {
                    DISABLED_REASON.to_owned()
                };
                self.emit(Effect::Quit { session, reason });
            } else if !self.owns(session) {
                let reason = self.quit_reason();
                self.emit(Effect::Quit { session, reason });
            }
            return;
        };
        if !w.spy(s.id).is_some_and(|spy| spy.enabled) {
            self.leaving.insert(
                session,
                Leaving {
                    id: s.id,
                    reintroduce: false,
                },
            );
            self.emit(Effect::Quit {
                session,
                reason: DISABLED_REASON.to_owned(),
            });
            self.settle(w);
            return;
        }
        self.live.insert(
            s.id,
            Live {
                session,
                nick: s.nick,
            },
        );
        if w.config.spy_clients_join_console {
            let console = w.config.console_channel.clone();
            self.join(w, session, &console);
        }
        if let Some(channel) = w.config.spy_clients_channel.clone() {
            self.join(w, session, &channel);
        }
        self.schedule_quit(w, s.id);
        self.settle(w);
    }

    /// The core refused the spy of `tag`: a nick refusal is asked again with a suffix (up to [`NICK_REFUSALS`]
    /// times), anything else is logged.
    ///
    /// A spy still on its way at a hot upgrade comes back refused with the core's [`HOT_UPGRADE`]: it is asked again
    /// under its own nick. One that had been given a session may still be in the state (the core quits it just before
    /// the `Ready`): while its nick is taken it waits [`RETURN_FIRST`] seconds for it to leave, then is asked again
    /// (with a suffix only if the nick is taken still).
    pub fn refused(&mut self, w: &World<'_>, tag: u64, reason: &str) {
        let Some(s) = self.spawning.remove(&tag) else {
            return;
        };
        let spy = w.spy(s.id).cloned();
        match spy {
            Some(spy) if reason == HOT_UPGRADE => {
                if self.nick_taken(w, &spy.nick) {
                    let due = w.now_ms.saturating_add(RETURN_FIRST.saturating_mul(1000));
                    self.returns.insert(spy.id, due);
                } else {
                    self.introduce(w, &spy, false, s.refusals);
                }
            }
            Some(spy) if reason.contains("nick") && s.refusals < NICK_REFUSALS => {
                self.introduce(w, &spy, true, s.refusals + 1);
            }
            _ => {
                self.emit(Effect::Log(format!(
                    "spy client {} ({}) refused: {reason}",
                    s.id, s.nick
                )));
                // The network refused it for good (an account name IRCu cannot hold, a mode the grant does not
                // allow, ...): say so where the opers look, as for a spy the core cannot introduce.
                self.console(format!(
                    "[SpyClient] Spy client id {} ({}) refused by the network: {reason}.",
                    s.id, s.nick
                ));
            }
        }
        self.settle(w);
    }

    /// GNUWorld's `scheduleSpyClientPersonalQuit` (`dronescan.cc` 4096-4113): spy `id` quits after a random time in
    /// `[spy_client_quit_min, spy_client_quit_max]`.
    fn schedule_quit(&mut self, w: &World<'_>, id: i32) {
        let delay = self.draw(
            w.config.spy_client_quit_min.as_secs(),
            w.config.spy_client_quit_max.as_secs(),
        );
        self.quits
            .insert(id, w.now_ms.saturating_add(delay.saturating_mul(1000)));
    }

    /// GNUWorld's `retireAndReplaceSpyClient` without the return (`dronescan.cc` 4160-4175): spy `id` is off the
    /// network, each of its channels promotes its second spy or schedules a replacement.
    fn retire(&mut self, w: &World<'_>, id: i32) {
        self.quits.remove(&id);
        let chans = self.covers.get(&id).cloned().unwrap_or_default();
        for key in chans {
            let forcejoin = w.monitored.get(&key).is_some_and(|c| c.forcejoin);
            self.untrack(w, id, &key, true, forcejoin);
        }
        self.live.remove(&id);
    }

    /// GNUWorld's `handleSpyClientPersonalQuit` (`dronescan.cc` 4134-4141): spy `id` quits with a random reason and is
    /// retired; it comes back once gone.
    pub fn personal_quit(&mut self, w: &World<'_>, id: i32) {
        let Some(session) = self.live.get(&id).map(|l| l.session) else {
            return;
        };
        let reason = self.quit_reason();
        self.emit(Effect::Quit { session, reason });
        self.leaving.insert(
            session,
            Leaving {
                id,
                reintroduce: true,
            },
        );
        self.retire(w, id);
    }

    /// The network no longer has the spy `session` (`PoolEvent::Gone`): a quit the module asked for ends there (a
    /// personal quit's spy comes back); any other leaving (a kill, a G-line, a collision, a split) retires the spy
    /// and introduces it again after a backoff ([`RETURN_FIRST`] seconds, doubled per repeat) (GNUWorld's `OnKill` and `OnQuit`, `dronescan.cc`
    /// 508-518, introduce it on the next tick).
    ///
    /// The core reports a user's quit before its `Gone`, so the quit was seen while the spy was still owned; a spy
    /// still in the state is remembered until its quit comes ([`Spies::was_spy`]).
    pub fn gone(&mut self, w: &World<'_>, session: SessionId) {
        self.quit_retry.remove(&session);
        if w.net.users.contains_key(&session) {
            self.former.insert(session);
        }
        if let Some(leaving) = self.leaving.remove(&session) {
            if leaving.reintroduce
                && let Some(spy) = w.spy(leaving.id).cloned()
            {
                self.introduce(w, &spy, false, 0);
            }
            return;
        }
        let Some(id) = self.id_of(session) else {
            return;
        };
        self.retire(w, id);
        let delay = self.return_delay(w, id);
        self.returns
            .insert(id, w.now_ms.saturating_add(delay.saturating_mul(1000)));
    }

    /// How long spy `id`, gone unasked now, waits to come back (seconds): [`RETURN_FIRST`], doubled for each leaving
    /// within [`RETURN_WINDOW`] of the one before, at most [`RETURN_MAX`], so a spy killed on sight does not loop
    /// (a deviation, proposed: GNUWorld brings it back on the next tick).
    fn return_delay(&mut self, w: &World<'_>, id: i32) -> u64 {
        let now = w.now_secs();
        let delay = match self.kills.get(&id) {
            Some((last_delay, at)) if now - at <= RETURN_WINDOW => {
                last_delay.saturating_mul(2).min(RETURN_MAX)
            }
            _ => RETURN_FIRST,
        };
        self.kills.insert(id, (delay, now));
        delay
    }

    /// GNUWorld's `detachSpyClient` (`dronescan.cc` 3773-3809): spy `id` parts its channels without replacement and
    /// quits for good. One on its way is quit when it lands.
    pub fn detach(&mut self, w: &World<'_>, id: i32) {
        self.spawning.retain(|_, s| s.id != id);
        for leaving in self.leaving.values_mut().filter(|l| l.id == id) {
            leaving.reintroduce = false;
        }
        self.returns.remove(&id);
        let Some(session) = self.live.get(&id).map(|l| l.session) else {
            self.settle(w);
            return;
        };
        self.quits.remove(&id);
        let chans = self.covers.get(&id).cloned().unwrap_or_default();
        for key in chans {
            self.part(w, id, &key);
        }
        self.live.remove(&id);
        self.leaving.insert(
            session,
            Leaving {
                id,
                reintroduce: false,
            },
        );
        self.emit(Effect::Quit {
            session,
            reason: DISABLED_REASON.to_owned(),
        });
        self.settle(w);
    }

    /// GNUWorld's `quitAllSpyClientsForShutdown` (`dronescan.cc` 4287-4306): every spy on the network quits with a
    /// random reason, without parting first, and the channels are forgotten.
    pub fn shutdown(&mut self) {
        let live = std::mem::take(&mut self.live);
        for (id, l) in live {
            let reason = self.quit_reason();
            self.emit(Effect::Quit {
                session: l.session,
                reason,
            });
            self.leaving.insert(
                l.session,
                Leaving {
                    id,
                    reintroduce: false,
                },
            );
        }
        self.active.clear();
        self.covers.clear();
        self.second.clear();
        self.quits.clear();
    }

    /// GNUWorld's `resyncSpyClients` (`dronescan.cc` 4314-4382), after REHASH: a spy no longer in the table or
    /// disabled is detached; one enabled and not present is introduced; a channel left without its spy gets a
    /// replacement within ten seconds, or GNUWorld's line.
    pub fn resync(&mut self, w: &World<'_>) {
        let stale: Vec<i32> = self
            .live
            .keys()
            .copied()
            .filter(|id| !w.spy(*id).is_some_and(|s| s.enabled))
            .collect();
        let mut orphaned = Vec::new();
        for id in &stale {
            orphaned.extend(self.covers.get(id).cloned().unwrap_or_default());
        }
        for id in stale {
            self.detach(w, id);
            self.console(format!(
                "[SpyClient] Detached spy client id {id} (removed or disabled in DB)."
            ));
        }
        self.introduce_all(w);
        for key in orphaned {
            if self.stopped.contains(&key) || self.active.contains_key(&key) {
                continue;
            }
            let Some(mc) = w.monitored.get(&key) else {
                continue;
            };
            if !mc.enabled || mc.joinasservice {
                continue;
            }
            if self.select(w, &key, mc.forcejoin, false, None).is_some() {
                self.schedule_join(w, &key, mc.forcejoin, 0, 10);
            } else {
                let text = format!(
                    "[SpyClient] No available spy client to take over {key} after removal ({}).",
                    self.diagnostic
                );
                self.console(text);
            }
        }
    }

    /// The core's pool as it is now (`PoolEvent::Resync`): a spy believed on the network and not in `landed` is gone;
    /// the landed ones the module waited for land.
    pub fn pool_resync(&mut self, w: &World<'_>, landed: &[(u64, SessionId)]) {
        let sessions: Vec<SessionId> = self
            .live
            .values()
            .map(|l| l.session)
            .chain(self.leaving.keys().copied())
            .filter(|s| !landed.iter().any(|(_, l)| l == s))
            .collect();
        for session in sessions {
            self.gone(w, session);
        }
        for (tag, session) in landed {
            if self.spawning.contains_key(tag) {
                self.landed(w, *tag, *session);
            } else if !self.owns(*session) {
                // Landed under a tag the module dropped (a spy detached on its way): quit.
                let reason = self.quit_reason();
                self.emit(Effect::Quit {
                    session: *session,
                    reason,
                });
            }
        }
    }
}
