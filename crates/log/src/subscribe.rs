//! Log subscriptions: a module instance receiving its own log records.
//!
//! A module logs under the target `module::<instance>` (and targets below it). A subscription
//! made with [`LogSubscriber::subscribe`](crate::LogSubscriber::subscribe) receives every record whose
//! target is `module::<instance>` or lies below it (`module::<instance>::…`) and whose level is at
//! or above the subscription's minimum level, as a [`LogRecord`]. It is independent of the
//! configured levels and sinks: a subscription at `debug` sees its instance's debug records even
//! when the configured level is `info`.
//!
//! The producer side is a `tracing` layer that never blocks: each subscription has a bounded
//! queue of [`QUEUE_CAPACITY`] records, and a record that finds it full is dropped and counted
//! ([`LogSubscription::dropped`]). Lossy by design, like the irc sinks.
//!
//! # No feedback loop
//!
//! A module that logs while handling one of its own records would receive that log line as a
//! new record, and so on. To break the loop, whoever delivers a record runs the handler inside
//! [`handling_log_record`], which marks the running task (a tokio task-local, so it holds across
//! `.await` points and whatever thread the task runs on). Records emitted while the mark is set
//! are not delivered to that instance's subscription; other instances' subscriptions still get
//! theirs. Tasks spawned from the handler do not inherit the mark.
//!
//! Dropping the [`LogSubscription`] unsubscribes and closes the record stream.

use std::future::Future;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock, RwLockReadGuard};

use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::mpsc::{self, Receiver, Sender};
use tracing::level_filters::LevelFilter;
use tracing::subscriber::Interest;
use tracing::{Event, Level, Metadata, Subscriber};
use tracing_subscriber::Layer;
use tracing_subscriber::layer::{Context, Filter};

use crate::irc_sink::{LineVisitor, matches_prefix, truncate};

/// The longest [`LogRecord::text`], in bytes; a longer one is cut on a char boundary and ends
/// with `…`.
pub const MAX_RECORD_BYTES: usize = 4096;
/// Capacity of each subscription's record queue.
pub const QUEUE_CAPACITY: usize = 256;
/// Module targets start with this; nothing else can match a subscription.
const MODULE_PREFIX: &str = "module::";

/// A log record delivered to a subscribed module.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogRecord {
    /// The record's target: `module::<instance>` or a target below it.
    pub target: String,
    /// The record's level.
    pub level: Level,
    /// The message followed by the other fields as ` key=value`, with every control character
    /// except the IRC formatting codes replaced by a space (as the irc sinks do), and cut to at
    /// most [`MAX_RECORD_BYTES`] bytes.
    pub text: String,
}

tokio::task_local! {
    /// The instance whose log record the current task is handling, if any.
    static HANDLING: String;
}

/// Runs `fut` marked as handling a log record of `instance`: records `instance` emits meanwhile
/// (on this task) are not delivered back to its subscription. See the module docs.
pub async fn handling_log_record<F: Future>(instance: &str, fut: F) -> F::Output {
    HANDLING.scope(instance.to_owned(), fut).await
}

fn handling(instance: &str) -> bool {
    HANDLING.try_with(|i| i == instance).unwrap_or(false)
}

struct Entry {
    id: u64,
    instance: String,
    /// `module::<instance>`.
    prefix: String,
    min_level: Level,
    tx: Sender<LogRecord>,
    drops: Arc<AtomicU64>,
}

/// Every live subscription, shared by the layer, its filter, the handle and the subscriptions.
///
/// Behind a std [`RwLock`]: the layer only reads it, and writers (subscribe, unsubscribe) hold
/// it for a push or a removal.
#[derive(Default)]
pub(crate) struct Subscriptions {
    entries: RwLock<Vec<Entry>>,
    /// Serialises updates, so that the max level stored last is computed from the entries as
    /// changed last. Held across the interest rebuild, but never taken by the logging paths.
    updating: Mutex<()>,
    next_id: AtomicU64,
    /// The most verbose level any subscription wants, as [`encode`]d; 0 (off) without any.
    max_level: AtomicU8,
}

fn encode(level: LevelFilter) -> u8 {
    match level.into_level() {
        None => 0,
        Some(Level::ERROR) => 1,
        Some(Level::WARN) => 2,
        Some(Level::INFO) => 3,
        Some(Level::DEBUG) => 4,
        Some(Level::TRACE) => 5,
    }
}

fn decode(code: u8) -> LevelFilter {
    match code {
        0 => LevelFilter::OFF,
        1 => LevelFilter::ERROR,
        2 => LevelFilter::WARN,
        3 => LevelFilter::INFO,
        4 => LevelFilter::DEBUG,
        _ => LevelFilter::TRACE,
    }
}

impl Subscriptions {
    fn read(&self) -> RwLockReadGuard<'_, Vec<Entry>> {
        // Plain data, consistent even if a writer panicked.
        self.entries.read().unwrap_or_else(|e| e.into_inner())
    }

    fn max_level(&self) -> LevelFilter {
        decode(self.max_level.load(Ordering::Relaxed))
    }

    /// Changes the entries with `f`, then updates the max level; when it changed, every
    /// callsite's cached interest is rebuilt so the new level takes effect.
    ///
    /// The whole update runs under `updating`: two concurrent updates could otherwise store their
    /// max levels in the opposite order to their changes, leaving a live subscription filtered
    /// out. The entries lock itself is released before the rebuild, so logging threads are not
    /// held up by it; the rebuild only reads the atomic max level (see [`SubscribeFilter`]), never
    /// a lock of ours, so it cannot deadlock.
    fn update(&self, f: impl FnOnce(&mut Vec<Entry>)) {
        let _updating = self.updating.lock().unwrap_or_else(|e| e.into_inner());
        let max = {
            let mut entries = self.entries.write().unwrap_or_else(|e| e.into_inner());
            f(&mut entries);
            entries
                .iter()
                .map(|e| LevelFilter::from_level(e.min_level))
                .max()
                .unwrap_or(LevelFilter::OFF)
        };
        let old = self.max_level.swap(encode(max), Ordering::Relaxed);
        if old != encode(max) {
            tracing::callsite::rebuild_interest_cache();
        }
    }

    pub(crate) fn subscribe(
        self: &Arc<Self>,
        instance: &str,
        min_level: Level,
    ) -> (LogSubscription, Receiver<LogRecord>) {
        let (tx, rx) = mpsc::channel(QUEUE_CAPACITY);
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let drops = Arc::new(AtomicU64::new(0));
        let entry = Entry {
            id,
            instance: instance.to_owned(),
            prefix: format!("{MODULE_PREFIX}{instance}"),
            min_level,
            tx,
            drops: Arc::clone(&drops),
        };
        self.update(|entries| entries.push(entry));
        let sub = LogSubscription {
            id,
            subs: Arc::clone(self),
            drops,
        };
        (sub, rx)
    }

    pub(crate) fn len(&self) -> usize {
        self.read().len()
    }
}

/// A live log subscription. Dropping it unsubscribes and closes its record stream.
pub struct LogSubscription {
    id: u64,
    subs: Arc<Subscriptions>,
    drops: Arc<AtomicU64>,
}

impl LogSubscription {
    /// Records dropped because the queue was full.
    pub fn dropped(&self) -> u64 {
        self.drops.load(Ordering::Relaxed)
    }
}

impl std::fmt::Debug for LogSubscription {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LogSubscription")
            .field("id", &self.id)
            .field("dropped", &self.dropped())
            .finish()
    }
}

impl Drop for LogSubscription {
    fn drop(&mut self) {
        let id = self.id;
        self.subs.update(|entries| entries.retain(|e| e.id != id));
    }
}

/// The producer side: queues matching records for each subscription, never blocking.
pub(crate) struct SubscribeLayer {
    pub(crate) subs: Arc<Subscriptions>,
}

impl<S: Subscriber> Layer<S> for SubscribeLayer {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let meta = event.metadata();
        let target = meta.target();
        let entries = self.subs.read();
        let mut text: Option<String> = None;
        for entry in entries.iter() {
            if *meta.level() > entry.min_level
                || !matches_prefix(target, &entry.prefix)
                || handling(&entry.instance)
            {
                continue;
            }
            let text = text.get_or_insert_with(|| {
                let mut visitor = LineVisitor::default();
                event.record(&mut visitor);
                let mut text = visitor.text();
                truncate(&mut text, MAX_RECORD_BYTES);
                text
            });
            let record = LogRecord {
                target: target.to_owned(),
                level: *meta.level(),
                text: text.clone(),
            };
            match entry.tx.try_send(record) {
                Ok(()) => {}
                Err(TrySendError::Full(_)) => {
                    entry.drops.fetch_add(1, Ordering::Relaxed);
                }
                // The receiver is gone: nobody would see the record or the count.
                Err(TrySendError::Closed(_)) => {}
            }
        }
    }
}

/// The layer's own filter: only module targets, and only at the most verbose level any
/// subscription wants. Independent of the sinks' level filters.
pub(crate) struct SubscribeFilter {
    pub(crate) subs: Arc<Subscriptions>,
}

impl<S> Filter<S> for SubscribeFilter {
    fn enabled(&self, meta: &Metadata<'_>, _cx: &Context<'_, S>) -> bool {
        *meta.level() <= self.subs.max_level() && meta.target().starts_with(MODULE_PREFIX)
    }

    fn callsite_enabled(&self, meta: &'static Metadata<'static>) -> Interest {
        // Subscriptions come and go, so a module callsite is asked every time; any other
        // callsite can never match.
        if meta.target().starts_with(MODULE_PREFIX) {
            Interest::sometimes()
        } else {
            Interest::never()
        }
    }

    fn max_level_hint(&self) -> Option<LevelFilter> {
        Some(self.subs.max_level())
    }
}
