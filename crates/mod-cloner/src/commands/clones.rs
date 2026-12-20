//! The module's clones: the queue LOADCLONES fills, the users asked of the core and not yet landed, the landed
//! clones, and the CYCLE and delayed JOIN settings the timers work from.
//!
//! A clone the core refuses (a nick in use, the land timeout, a lost link, a hot upgrade) goes back to the end of the
//! queue with its settings and channels, at most [`MAX_RETRIES`] times; then it is dropped.
//!
//! After a hot upgrade the core announces the clones of the previous instance as landed, under the tags that instance
//! gave them. Such a `Landed` whose tag is not pending, or whose session is already a clone, only adds the session to
//! the clone list; every `Landed` moves the next tag past its own, so the clones asked of the core later never reuse
//! one. A re-announce that comes after the new instance has asked for clones under the same tags is told apart only
//! by its session being a clone already.
//!
//! The list is also reconciled with the pool users the core holds ([`Clones::reconcile`]), so a pool event the module
//! missed cannot leave it wrong for good: a clone the core no longer owns is dropped, a pending clone it holds as
//! landed lands, and a user it holds that the module does not know is adopted, with unknown settings. A clone the
//! module asked the core to quit is not taken back meanwhile. On link loss the list is cleared ([`Clones::link_lost`]).

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use rustworld_core::PoolEvent;
use rustworld_mesh::SessionId;

/// How one clone is to be introduced (GNUWorld's `cloneSettings`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CloneSettings {
    /// `-i`: the ident starts with `~`.
    pub ident: bool,
    /// `-o`: user mode `o`.
    pub mode_o: bool,
    /// `-k`: user mode `k`.
    pub mode_k: bool,
    /// `-r`: logged in to an account.
    pub mode_r: bool,
    /// `-x`: user mode `x`.
    pub mode_x: bool,
    /// How many times the core refused this clone and it was queued again.
    pub retries: u8,
    /// Channels it joins once landed (a cycled clone's channels).
    pub channels: Vec<String>,
}

/// How many times a clone the core refuses is queued again before it is dropped.
pub const MAX_RETRIES: u8 = 2;

/// How many reconciles (one per tick of the timer) a clone the module asked the core to quit is held back from being
/// adopted again while the core still holds it; past that its quit counts as lost.
pub const QUIT_WAIT: u8 = 5;

/// What [`Clones::on_pool`] made of a pool event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Followed {
    /// A pending clone landed; the settings it was introduced with.
    Landed(CloneSettings),
    /// A refused clone was queued again.
    Retried,
    /// A refused clone was dropped: it was refused [`MAX_RETRIES`] times already.
    GaveUp,
    /// Nothing pending was concerned: a re-announced clone, a gone one, or a tag the module did not ask for.
    Other,
}

/// What [`Clones::reconcile`] changed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reconciled {
    /// Pending clones the core holds as landed: their sessions and the settings they were introduced with.
    pub landed: Vec<(SessionId, CloneSettings)>,
    /// Users of the pool the module did not know of, now clones.
    pub adopted: usize,
    /// Clones the core no longer holds, dropped.
    pub dropped: usize,
}

/// A running CYCLE: every `secs` seconds, `percent` of the clones quit and are queued again.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cycle {
    /// Seconds between cycles, at least 1.
    pub secs: u32,
    /// Percentage of the clones cycled, 0 to 100.
    pub percent: f64,
}

/// A JOIN with `-d`: `per_second` clones join `channel` each second until `remaining` have been tried.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DelayedJoin {
    /// The channel, by name.
    pub channel: String,
    /// Clones joined per second.
    pub per_second: usize,
    /// Clones still to join.
    pub remaining: usize,
    /// Ticks in a row at which the host was too busy to take the round ([`crate::commands::Busy`]).
    pub busy_rounds: u32,
}

/// The module's clones and the settings of its timers.
#[derive(Debug, Default)]
pub struct Clones {
    /// Landed clones, oldest first.
    pub clones: Vec<SessionId>,
    /// Clones queued and not yet asked of the core.
    queue: VecDeque<CloneSettings>,
    /// Clones asked of the core and not yet landed or refused, by tag.
    pending: BTreeMap<u64, CloneSettings>,
    /// Clones the module asked the core to quit, until the core no longer holds them, each with the reconciles left
    /// before its quit counts as lost ([`QUIT_WAIT`]).
    quitting: BTreeMap<SessionId, u8>,
    /// The tag of the next clone asked of the core.
    next_tag: u64,
    /// Counts [`Clones::set_cycle`] calls, so that a CYCLE set again, even the same one, restarts its interval.
    cycle_generation: u64,
    /// The running CYCLE, if any.
    pub cycle: Option<Cycle>,
    /// The delayed JOIN in progress, if any.
    pub delayed_join: Option<DelayedJoin>,
}

impl Clones {
    /// No clones, nothing queued, no CYCLE or delayed JOIN.
    pub fn new() -> Clones {
        Clones::default()
    }

    /// Sets the CYCLE (`None`: stops it); its interval starts again, even when it is the one already running.
    pub fn set_cycle(&mut self, cycle: Option<Cycle>) {
        self.cycle = cycle;
        self.cycle_generation = self.cycle_generation.wrapping_add(1);
    }

    /// How many times [`Clones::set_cycle`] was called.
    pub fn cycle_generation(&self) -> u64 {
        self.cycle_generation
    }

    /// Queues `n` clones introduced as `settings`.
    pub fn enqueue(&mut self, settings: &CloneSettings, n: usize) {
        self.queue.extend(std::iter::repeat_n(settings, n).cloned());
    }

    /// Clones queued and not yet asked of the core.
    pub fn queued(&self) -> usize {
        self.queue.len()
    }

    /// Clones asked of the core and not yet landed or refused.
    pub fn pending(&self) -> usize {
        self.pending.len()
    }

    /// Every clone of the instance: landed, pending and queued.
    pub fn total(&self) -> usize {
        self.clones.len() + self.pending.len() + self.queue.len()
    }

    /// Takes up to `n` clones off the front of the queue and holds them as pending under fresh tags, returned with
    /// their settings in queue order: the users to ask of the core.
    pub fn drain(&mut self, n: usize) -> Vec<(u64, CloneSettings)> {
        let take = n.min(self.queue.len());
        self.queue
            .drain(..take)
            .map(|settings| {
                let tag = self.next_tag;
                self.next_tag = self.next_tag.wrapping_add(1);
                self.pending.insert(tag, settings.clone());
                (tag, settings)
            })
            .collect()
    }

    /// Puts clones taken by [`Clones::drain`] back at the front of the queue, in their order, and stops holding them
    /// as pending: the core did not take them, and a later burst asks for them again.
    pub fn requeue(&mut self, drained: Vec<(u64, CloneSettings)>) {
        for (tag, settings) in drained.into_iter().rev() {
            self.pending.remove(&tag);
            self.queue.push_front(settings);
        }
    }

    /// Stops holding pending clone `tag`: it was dropped without asking the core.
    pub fn drop_pending(&mut self, tag: u64) {
        self.pending.remove(&tag);
    }

    /// The settings of pending clone `tag`.
    pub fn pending_settings(&self, tag: u64) -> Option<&CloneSettings> {
        self.pending.get(&tag)
    }

    /// Follows a pool event: a landed clone joins the clones, a refused one is queued again (or dropped once its
    /// retries are used up), a gone one is forgotten.
    pub fn on_pool(&mut self, event: &PoolEvent) -> Followed {
        match event {
            PoolEvent::Landed { tag, session } => {
                self.next_tag = self.next_tag.max(tag.wrapping_add(1));
                if self.clones.contains(session) {
                    return Followed::Other;
                }
                self.clones.push(*session);
                self.pending
                    .remove(tag)
                    .map_or(Followed::Other, Followed::Landed)
            }
            PoolEvent::Refused { tag, .. } => match self.pending.remove(tag) {
                Some(settings) if settings.retries < MAX_RETRIES => {
                    self.queue.push_back(CloneSettings {
                        retries: settings.retries + 1,
                        ..settings
                    });
                    Followed::Retried
                }
                Some(_) => Followed::GaveUp,
                None => Followed::Other,
            },
            PoolEvent::Gone { session, .. } => {
                self.forget(*session);
                self.quitting.remove(session);
                Followed::Other
            }
            PoolEvent::Resync { .. } => Followed::Other,
        }
    }

    /// Forgets landed clone `session`.
    pub fn forget(&mut self, session: SessionId) {
        self.clones.retain(|s| *s != session);
    }

    /// Forgets landed clone `session`, which the core was asked to quit: a reconcile does not take it back while the
    /// core still holds it, for [`QUIT_WAIT`] reconciles; then the quit counts as lost and the clone is adopted again.
    pub fn quitting(&mut self, session: SessionId) {
        self.forget(session);
        self.quitting.insert(session, QUIT_WAIT);
    }

    /// How many clones the module asked the core to quit that it still holds.
    pub fn quitting_count(&self) -> usize {
        self.quitting.len()
    }

    /// Reconciles the clones with `owned`, the pool users the core holds (tag and session; see the module docs).
    pub fn reconcile(&mut self, owned: &[(u64, SessionId)]) -> Reconciled {
        let sessions: BTreeSet<SessionId> = owned.iter().map(|(_, s)| *s).collect();
        let before = self.clones.len();
        self.clones.retain(|s| sessions.contains(s));
        self.quitting.retain(|s, _| sessions.contains(s));
        // A quit still waited for after `QUIT_WAIT` reconciles was lost: its clone is adopted again below.
        self.quitting.retain(|_, left| {
            *left = left.saturating_sub(1);
            *left > 0
        });
        let mut r = Reconciled {
            dropped: before - self.clones.len(),
            ..Reconciled::default()
        };
        let known: BTreeSet<SessionId> = self.clones.iter().copied().collect();
        for &(tag, session) in owned {
            if known.contains(&session) || self.quitting.contains_key(&session) {
                continue;
            }
            self.next_tag = self.next_tag.max(tag.wrapping_add(1));
            self.clones.push(session);
            match self.pending.remove(&tag) {
                Some(settings) => r.landed.push((session, settings)),
                None => r.adopted += 1,
            }
        }
        r
    }

    /// The link is lost: the network dropped every clone with it. The pending clones stay, for the core refuses them.
    pub fn link_lost(&mut self) {
        self.clones.clear();
        self.quitting.clear();
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use rustworld_core::GoneReason;

    use super::*;

    #[test]
    fn drain_tags_queued_clones_in_order() {
        let mut c = Clones::new();
        let o = CloneSettings {
            mode_o: true,
            ..CloneSettings::default()
        };
        c.enqueue(&CloneSettings::default(), 2);
        c.enqueue(&o, 1);
        assert_eq!((c.queued(), c.total()), (3, 3));
        let first = c.drain(2);
        assert_eq!(first.iter().map(|(t, _)| *t).collect::<Vec<_>>(), [0, 1]);
        assert_eq!((c.queued(), c.pending()), (1, 2));
        let rest = c.drain(10);
        assert_eq!(rest, vec![(2, o.clone())]);
        assert!(c.drain(5).is_empty());
        assert_eq!(c.pending_settings(2), Some(&o));
    }

    #[test]
    fn requeued_clones_go_back_to_the_front_in_order() {
        let mut c = Clones::new();
        let flag = |i| CloneSettings {
            channels: vec![format!("#{i}")],
            ..CloneSettings::default()
        };
        for i in 0..4 {
            c.enqueue(&flag(i), 1);
        }
        let drained = c.drain(3);
        assert_eq!((c.queued(), c.pending()), (1, 3));
        c.requeue(drained);
        assert_eq!((c.queued(), c.pending(), c.total()), (4, 0, 4));
        let again: Vec<CloneSettings> = c.drain(4).into_iter().map(|(_, s)| s).collect();
        assert_eq!(again, (0..4).map(flag).collect::<Vec<_>>());
        c.drop_pending(4);
        assert_eq!(c.pending(), 3);
    }

    fn landed(tag: u64, session: u128) -> PoolEvent {
        PoolEvent::Landed {
            tag,
            session: SessionId(session),
        }
    }

    fn refused(tag: u64) -> PoolEvent {
        PoolEvent::Refused {
            tag,
            reason: "nick in use".into(),
        }
    }

    #[test]
    fn a_pending_clone_lands_with_its_settings() {
        let mut c = Clones::new();
        let s = CloneSettings {
            mode_x: true,
            channels: vec!["#old".into()],
            ..CloneSettings::default()
        };
        c.enqueue(&s, 1);
        c.drain(1);
        assert_eq!(c.on_pool(&landed(0, 9)), Followed::Landed(s));
        assert_eq!((c.clones.clone(), c.pending()), (vec![SessionId(9)], 0));
        c.forget(SessionId(9));
        assert!(c.clones.is_empty());
    }

    #[test]
    fn a_refused_clone_is_queued_again_with_its_channels_until_its_retries_run_out() {
        let mut c = Clones::new();
        let s = CloneSettings {
            mode_k: true,
            channels: vec!["#a".into(), "#b".into()],
            ..CloneSettings::default()
        };
        c.enqueue(&s, 1);
        for retry in 1..=MAX_RETRIES {
            let [(tag, _)] = c.drain(1)[..] else {
                panic!("not queued");
            };
            assert_eq!(c.on_pool(&refused(tag)), Followed::Retried);
            assert_eq!((c.queued(), c.pending()), (1, 0));
            let again = c.drain(1);
            assert_eq!(again[0].1.channels, s.channels);
            assert_eq!(again[0].1.retries, retry);
            assert!(again[0].1.mode_k);
            c.requeue(again);
        }
        let [(tag, _)] = c.drain(1)[..] else {
            panic!("not queued");
        };
        assert_eq!(c.on_pool(&refused(tag)), Followed::GaveUp);
        assert_eq!(c.total(), 0);
        // A tag the module never asked for (another instance's) changes nothing.
        assert_eq!(c.on_pool(&refused(77)), Followed::Other);
    }

    #[test]
    fn re_announced_clones_join_the_list_and_move_the_tags_on() {
        let mut c = Clones::new();
        for tag in 0..=5 {
            assert_eq!(
                c.on_pool(&landed(tag, 0x100 + u128::from(tag))),
                Followed::Other
            );
        }
        assert_eq!(c.clones.len(), 6);
        c.enqueue(&CloneSettings::default(), 3);
        let tags: Vec<u64> = c.drain(3).into_iter().map(|(t, _)| t).collect();
        assert_eq!(tags, [6, 7, 8]);
        assert_eq!(c.pending(), 3);
        // A re-announce of a known clone, even under a pending tag, leaves the pending clone alone.
        assert_eq!(c.on_pool(&landed(7, 0x101)), Followed::Other);
        assert_eq!((c.clones.len(), c.pending()), (6, 3));
        assert_eq!(
            c.on_pool(&landed(7, 0x200)),
            Followed::Landed(CloneSettings::default())
        );
        assert_eq!((c.clones.len(), c.pending()), (7, 2));
        // A higher re-announced tag moves the next tag past it.
        c.on_pool(&landed(40, 0x300));
        c.enqueue(&CloneSettings::default(), 1);
        assert_eq!(c.drain(1)[0].0, 41);
    }

    #[test]
    fn pool_events_track_the_clones() {
        let mut c = Clones::new();
        c.enqueue(&CloneSettings::default(), 3);
        c.drain(3);
        assert_eq!(
            c.on_pool(&landed(0, 5)),
            Followed::Landed(CloneSettings::default())
        );
        c.on_pool(&refused(1));
        assert_eq!(
            (c.clones.clone(), c.pending(), c.queued()),
            (vec![SessionId(5)], 1, 1)
        );
        c.on_pool(&PoolEvent::Gone {
            session: SessionId(5),
            tag: 0,
            reason: GoneReason::Killed,
        });
        assert!(c.clones.is_empty());
        assert_eq!(c.total(), 2);
    }

    /// Reconciling against the core's landed users: a clone the core no longer owns is dropped, a pending clone it
    /// holds as landed lands with its settings, and one it holds that the module does not know is adopted; a clone
    /// being quit is not taken back.
    #[test]
    fn reconcile_follows_the_core() {
        let mut c = Clones::new();
        let s = CloneSettings {
            mode_x: true,
            ..CloneSettings::default()
        };
        c.enqueue(&s, 2);
        c.drain(2);
        c.on_pool(&landed(0, 5));
        c.on_pool(&landed(10, 6));
        c.on_pool(&landed(11, 7));
        c.quitting(SessionId(7));
        // The core: 6 still, pending tag 1 landed as 8, an unknown 9 (tag 20), and 7 not gone yet.
        let r = c.reconcile(&[
            (10, SessionId(6)),
            (11, SessionId(7)),
            (1, SessionId(8)),
            (20, SessionId(9)),
        ]);
        assert_eq!(
            r,
            Reconciled {
                landed: vec![(SessionId(8), s.clone())],
                adopted: 1,
                dropped: 1,
            }
        );
        assert_eq!(c.clones, [SessionId(6), SessionId(8), SessionId(9)]);
        assert_eq!(c.pending(), 0);
        c.enqueue(&CloneSettings::default(), 1);
        assert_eq!(c.drain(1)[0].0, 21, "adopted tags are not reused");
        // Its late `Landed` changes nothing.
        assert_eq!(c.on_pool(&landed(1, 8)), Followed::Other);
        assert_eq!(c.clones.len(), 3);
        // Once the core no longer holds 7, a later reconcile forgets that it was being quit.
        assert_eq!(c.reconcile(&[(10, SessionId(6))]).dropped, 2);
        assert_eq!(
            c.reconcile(&[(10, SessionId(6)), (11, SessionId(7))])
                .adopted,
            1
        );
    }

    /// A quit that is lost (the core still holds the clone after [`QUIT_WAIT`] reconciles) stops holding the clone
    /// back: the next reconcile adopts it again, so it can be quit again.
    #[test]
    fn a_lost_quit_expires_and_the_clone_is_adopted_again() {
        let mut c = Clones::new();
        c.on_pool(&landed(0, 5));
        c.quitting(SessionId(5));
        assert_eq!(c.quitting_count(), 1);
        let owned = [(0, SessionId(5))];
        for _ in 1..QUIT_WAIT {
            assert_eq!(c.reconcile(&owned).adopted, 0);
            assert!(c.clones.is_empty());
        }
        assert_eq!(c.reconcile(&owned).adopted, 1);
        assert_eq!(c.clones, [SessionId(5)]);
        assert_eq!(c.quitting_count(), 0);
    }

    /// The link is lost: no clone is left, the pending ones wait for their refusals.
    #[test]
    fn link_loss_clears_the_landed_clones() {
        let mut c = Clones::new();
        c.enqueue(&CloneSettings::default(), 2);
        c.drain(2);
        c.on_pool(&landed(0, 5));
        c.link_lost();
        assert!(c.clones.is_empty());
        assert_eq!(c.pending(), 1);
        assert_eq!(c.on_pool(&refused(1)), Followed::Retried);
    }
}
