//! The G-line queue (GNUWorld's `glineQueue`, `processGlineQueue` and `recentlyGlinedIps`).
//!
//! Join-flood G-lines are not set at once: they are queued, and a timer sends `gb_count` of them every `gb_interval`
//! (the wiring in `flood::wire`). The queue holds each mask once (compared without case, as GNUWorld's `strcasecmp`).
//! When an entry comes up, an IP G-lined less than [`RECENT_WINDOW`] ago is skipped without counting against
//! `gb_count`; GNUWorld remembers the last [`RECENT_SIZE`] IPs it G-lined.
//!
//! The reason sent is GNUWorld's: `AUTO [<users>] <reason> - ID: <id>`, where `<users>` is the number of clients the
//! mask covers when it is sent and `<id>` is [`gline_id`] with prefix `E`.

use std::collections::VecDeque;
use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use tokio::time::Instant;

/// How long an IP G-lined stays "recently G-lined" (GNUWorld's 120 s).
pub const RECENT_WINDOW: Duration = Duration::from_secs(120);

/// How many recently G-lined IPs are remembered (GNUWorld's `RecentlyGlinedIpsSize`).
pub const RECENT_SIZE: usize = 150;

/// The G-line ID prefix of dronescan (GNUWorld's `generateGlineId('E')`).
pub const ID_PREFIX: char = 'E';

/// The counter behind [`next_gline_id`]: per process, never reset, as GNUWorld's.
static GLINE_ID_COUNTER: AtomicU64 = AtomicU64::new(0);

/// GNUWorld's `generateGlineId` (`libgnuworld/misc.cc`): `<prefix><unix seconds>-<counter>`.
pub fn gline_id(prefix: char, unix_secs: u64, counter: u64) -> String {
    format!("{prefix}{unix_secs}-{counter}")
}

/// The next G-line ID at `unix_secs`, from the process-wide counter.
pub fn next_gline_id(unix_secs: u64) -> String {
    gline_id(
        ID_PREFIX,
        unix_secs,
        GLINE_ID_COUNTER.fetch_add(1, Ordering::Relaxed),
    )
}

/// The reason a queued G-line is sent with: `AUTO [<users>] <reason> - ID: <id>` (without `AUTO ` when
/// `prefix_auto` is off).
pub fn gline_reason(prefix_auto: bool, users: usize, reason: &str, id: &str) -> String {
    let auto = if prefix_auto { "AUTO " } else { "" };
    format!("{auto}[{users}] {reason} - ID: {id}")
}

/// A G-line waiting in the queue (GNUWorld's `glineData`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct QueuedGline {
    /// The user part of the mask: `*` for every client on the IP.
    pub user: String,
    /// The IP.
    pub ip: IpAddr,
    /// The reason, before the user count and ID are added.
    pub reason: String,
    /// How long the G-line lasts.
    pub length: Duration,
    /// Whether the sent reason starts with `AUTO `.
    pub prefix_auto: bool,
}

impl QueuedGline {
    /// A G-line on `*@<ip>` with `AUTO ` in its reason, as the join floods queue them.
    pub fn on_ip(ip: IpAddr, reason: &str, length: Duration) -> QueuedGline {
        QueuedGline {
            user: "*".to_owned(),
            ip,
            reason: reason.to_owned(),
            length,
            prefix_auto: true,
        }
    }

    /// The mask: `<user>@<ip>`.
    pub fn mask(&self) -> String {
        format!("{}@{}", self.user, self.ip)
    }
}

/// The queue and the recently G-lined IPs.
#[derive(Debug, Default)]
pub struct GlineQueue {
    queue: VecDeque<QueuedGline>,
    /// Newest first, at most [`RECENT_SIZE`].
    recent: VecDeque<(IpAddr, Instant)>,
}

impl GlineQueue {
    /// An empty queue.
    pub fn new() -> GlineQueue {
        GlineQueue::default()
    }

    /// The G-lines waiting.
    pub fn len(&self) -> usize {
        self.queue.len()
    }

    /// Whether none is waiting.
    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    /// Whether a G-line on `mask` (any case) is waiting.
    pub fn contains(&self, mask: &str) -> bool {
        self.queue
            .iter()
            .any(|g| g.mask().eq_ignore_ascii_case(mask))
    }

    /// Queues `gline` at the back unless its mask is waiting already; whether it was queued.
    pub fn push(&mut self, gline: QueuedGline) -> bool {
        if self.contains(&gline.mask()) {
            return false;
        }
        self.queue.push_back(gline);
        true
    }

    /// Queues `gline` at the back even when its mask is waiting already, as GNUWorld queues a spam action's G-line
    /// (`dronescan.cc` 3470-3472); the second one is dropped when it comes up if the first was sent less than
    /// [`RECENT_WINDOW`] before.
    pub fn push_always(&mut self, gline: QueuedGline) {
        self.queue.push_back(gline);
    }

    /// Puts `gline` back at the front (it could not be sent).
    pub fn push_front(&mut self, gline: QueuedGline) {
        self.queue.push_front(gline);
    }

    /// Whether `ip` was G-lined less than [`RECENT_WINDOW`] before `now`.
    pub fn recently_glined(&self, ip: IpAddr, now: Instant) -> bool {
        self.recent
            .iter()
            .any(|(r, at)| *r == ip && now.saturating_duration_since(*at) < RECENT_WINDOW)
    }

    /// The next G-line to send at `now`, and how many entries were dropped on the way because their IP was G-lined
    /// recently; `None` once the queue is empty.
    pub fn next(&mut self, now: Instant) -> (Option<QueuedGline>, usize) {
        let mut skipped = 0;
        while let Some(gline) = self.queue.pop_front() {
            if self.recently_glined(gline.ip, now) {
                skipped += 1;
                continue;
            }
            return (Some(gline), skipped);
        }
        (None, skipped)
    }

    /// Records that `ip` was G-lined at `now`.
    pub fn sent(&mut self, ip: IpAddr, now: Instant) {
        self.recent.push_front((ip, now));
        self.recent.truncate(RECENT_SIZE);
    }

    /// The recently G-lined IPs, newest first, with when.
    pub fn recent(&self) -> impl Iterator<Item = &(IpAddr, Instant)> {
        self.recent.iter()
    }

    /// The G-lines waiting, first first.
    pub fn waiting(&self) -> impl Iterator<Item = &QueuedGline> {
        self.queue.iter()
    }

    /// The queue of `waiting` (first first) and `recent` (newest first, at most [`RECENT_SIZE`] kept): a hot
    /// upgrade's handover.
    pub fn restored(waiting: Vec<QueuedGline>, recent: Vec<(IpAddr, Instant)>) -> GlineQueue {
        let mut recent: VecDeque<(IpAddr, Instant)> = recent.into();
        recent.truncate(RECENT_SIZE);
        GlineQueue {
            queue: waiting.into(),
            recent,
        }
    }
}
