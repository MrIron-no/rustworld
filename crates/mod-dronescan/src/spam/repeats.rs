//! The repeat tracking of `TEXT_REPEAT` (GNUWorld's `repeatTrackMap` and `RepeatEntry`, `dronescan.cc` 2869-2921,
//! and its 60-second sweep, 1228-1242), with two caps GNUWorld does not have (a proposed deviation): at most
//! [`MAX_OCCURRENCES`] occurrences per text and [`MAX_ENTRIES`] texts, the oldest dropped beyond them. An entry keeps
//! its participants (each session with its occurrences in the window and the identity it last had) as occurrences come
//! and go, so a cross-user repeat does not walk its whole window on every message.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use rustworld_mesh::SessionId;

use super::score::{Actor, Occurrence};

/// The most occurrences one text keeps; older ones are dropped. A window holding this many repeats of one text has
/// long since fired.
pub const MAX_OCCURRENCES: usize = 10_000;

/// The most texts tracked; the one idle longest is dropped for a new one.
pub const MAX_ENTRIES: usize = 50_000;

/// The occurrences of one text in one scope, oldest first, its participants, and when it expires.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RepeatEntry {
    /// The occurrences, oldest first.
    pub occurrences: VecDeque<Occurrence>,
    /// Each session in `occurrences`: how many it has there, and the identity of its latest.
    pub participants: BTreeMap<SessionId, (usize, Actor)>,
    /// When the entry may be dropped (the last occurrence plus the event's `point_expiry`).
    pub expires_at: i64,
}

impl RepeatEntry {
    /// Drops the oldest occurrence.
    fn pop_front(&mut self) {
        let Some(old) = self.occurrences.pop_front() else {
            return;
        };
        if let Some((n, _)) = self.participants.get_mut(&old.actor.session) {
            *n -= 1;
            if *n == 0 {
                self.participants.remove(&old.actor.session);
            }
        }
    }

    /// Drops the occurrences `expiry` seconds old or older at `now` (`dronescan.cc` 2893-2894).
    pub fn evict(&mut self, now: i64, expiry: i64) {
        while self
            .occurrences
            .front()
            .is_some_and(|o| now.saturating_sub(o.ts) >= expiry)
        {
            self.pop_front();
        }
    }

    /// Drops the oldest occurrences until at most `keep` are left, the participants following.
    pub fn keep_newest(&mut self, keep: usize) {
        while self.occurrences.len() > keep {
            self.pop_front();
        }
    }

    /// Adds an occurrence; whether the cap dropped the oldest.
    pub fn push(&mut self, occurrence: Occurrence) -> bool {
        let entry = self
            .participants
            .entry(occurrence.actor.session)
            .or_insert_with(|| (0, occurrence.actor.clone()));
        entry.0 += 1;
        entry.1 = occurrence.actor.clone();
        self.occurrences.push_back(occurrence);
        let capped = self.occurrences.len() > MAX_OCCURRENCES;
        while self.occurrences.len() > MAX_OCCURRENCES {
            self.pop_front();
        }
        capped
    }
}

/// The tracked texts, by key (`super::score::repeat_key`), with an index by expiry for the cap.
#[derive(Debug, Clone, Default)]
pub struct Repeats {
    entries: BTreeMap<String, RepeatEntry>,
    by_expiry: BTreeSet<(i64, String)>,
}

impl Repeats {
    /// No text tracked.
    pub fn new() -> Repeats {
        Repeats::default()
    }

    /// How many texts are tracked.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether none is.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Forgets every text.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.by_expiry.clear();
    }

    /// The tracked texts by key.
    pub fn iter(&self) -> impl Iterator<Item = (&String, &RepeatEntry)> {
        self.entries.iter()
    }

    /// The entry of `key`, made when new; whether the cap on texts dropped one for it.
    pub fn entry(&mut self, key: &str) -> (&mut RepeatEntry, bool) {
        let mut capped = false;
        if !self.entries.contains_key(key) {
            while self.entries.len() >= MAX_ENTRIES {
                let Some((_, old)) = self.by_expiry.pop_first() else {
                    break;
                };
                self.entries.remove(&old);
                capped = true;
            }
            self.entries.insert(key.to_owned(), RepeatEntry::default());
            self.by_expiry.insert((0, key.to_owned()));
        }
        let entry = self.entries.entry(key.to_owned()).or_default();
        (entry, capped)
    }

    /// The tracking of `entries` (a hot upgrade's handover); beyond [`MAX_ENTRIES`] the texts that expire last are
    /// kept.
    pub fn restored(entries: Vec<(String, RepeatEntry)>) -> Repeats {
        let mut repeats = Repeats::new();
        let mut entries = entries;
        // The newest texts are kept when there are more than the cap.
        entries.sort_by_key(|(_, e)| std::cmp::Reverse(e.expires_at));
        entries.truncate(MAX_ENTRIES);
        for (key, entry) in entries {
            repeats.by_expiry.insert((entry.expires_at, key.clone()));
            repeats.entries.insert(key, entry);
        }
        repeats
    }

    /// Records that `key`'s entry now expires at `expires_at`.
    pub fn set_expiry(&mut self, key: &str, expires_at: i64) {
        let Some(entry) = self.entries.get_mut(key) else {
            return;
        };
        self.by_expiry.remove(&(entry.expires_at, key.to_owned()));
        entry.expires_at = expires_at;
        self.by_expiry.insert((expires_at, key.to_owned()));
    }

    /// GNUWorld's 60-second sweep (`scheduleRepeatGC`, `dronescan.cc` 1228-1242): drops the entries expired at `now`
    /// (`now > expires_at`).
    pub fn sweep(&mut self, now: i64) {
        while let Some((at, key)) = self.by_expiry.first().cloned() {
            if now <= at {
                break;
            }
            self.by_expiry.pop_first();
            self.entries.remove(&key);
        }
    }
}
