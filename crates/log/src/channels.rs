//! Log channels: irc sinks added and removed at runtime, such as the channels a module declares for its own records.
//!
//! [`LogHandle::add_channel`](crate::LogHandle::add_channel) adds one and returns a [`ChannelSink`] and the
//! channel's [`IrcSinkPump`](crate::irc_sink::IrcSinkPump). The channel forwards records like a configured irc sink:
//! those whose target matches its `targets` prefixes (all if empty) and none of its `exclude` prefixes, never
//! `rustworld::log` or below, at the levels of the `[logging]` config (and runtime overrides) capped at the channel's
//! own `level`, rate limited by its `rate`.
//! Dropping the [`ChannelSink`] removes the channel: nothing more is queued, and the pump ends once it has yielded
//! what was already queued.
//!
//! All channels share one layer, whose level filter is rebuilt with the sinks' on every reload and level change.
//! The layer never blocks: each channel has its own bounded queue, and a full queue drops and counts the line, as an
//! irc sink does.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock, RwLockReadGuard};

use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::mpsc::{self, Sender};
use tracing::level_filters::LevelFilter;
use tracing::{Event, Subscriber};
use tracing_subscriber::Layer;
use tracing_subscriber::layer::Context;

use crate::IrcLogLine;
use crate::config::RateConfig;
use crate::irc_sink::{
    CHANNEL_CAPACITY, Destination, IrcSettings, LineVisitor, SharedSettings, forwards,
};

/// What a log channel is: where it posts, what it forwards and how fast.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChannelSpec {
    /// The channel to post to.
    pub channel: String,
    /// The module instance whose pseudo-user posts.
    pub via: String,
    /// Target prefixes forwarded, matched at `::` boundaries; empty forwards every target.
    pub targets: Vec<String>,
    /// Target prefixes never forwarded, even when `targets` matches them.
    pub exclude: Vec<String>,
    /// Cap: no record more verbose than this level passes.
    pub level: String,
    /// Rate limit of the posted lines.
    pub rate: RateConfig,
}

struct Entry {
    id: u64,
    dest: Destination,
    cap: LevelFilter,
    settings: SharedSettings,
    tx: Sender<IrcLogLine>,
    drops: Arc<AtomicU64>,
}

/// Every live channel, shared by the layer, the handle and the [`ChannelSink`]s.
#[derive(Default)]
pub(crate) struct Channels {
    entries: RwLock<Vec<Entry>>,
    next_id: AtomicU64,
}

impl Channels {
    fn read(&self) -> RwLockReadGuard<'_, Vec<Entry>> {
        // Plain data, consistent even if a writer panicked.
        self.entries.read().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn len(&self) -> usize {
        self.read().len()
    }

    /// Whether a live channel posts to `channel` via `via`.
    pub(crate) fn has(&self, channel: &str, via: &str) -> bool {
        self.read()
            .iter()
            .any(|e| e.dest.channel == channel && e.dest.via == via)
    }

    /// Adds a channel and returns its sink, its line stream's parts and the settings shared with its pump.
    pub(crate) fn add(
        self: &Arc<Self>,
        spec: ChannelSpec,
        cap: LevelFilter,
    ) -> (ChannelSink, crate::PumpInput) {
        let (tx, rx) = mpsc::channel(CHANNEL_CAPACITY);
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let dest = Destination {
            channel: spec.channel,
            via: spec.via,
        };
        let settings = Arc::new(RwLock::new(IrcSettings {
            targets: spec.targets,
            exclude: spec.exclude,
            rate: spec.rate,
        }));
        let drops = Arc::new(AtomicU64::new(0));
        self.entries
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .push(Entry {
                id,
                dest: dest.clone(),
                cap,
                settings: Arc::clone(&settings),
                tx,
                drops: Arc::clone(&drops),
            });
        let sink = ChannelSink {
            id,
            channels: Arc::clone(self),
        };
        (sink, (rx, settings, dest, drops))
    }
}

/// A live log channel. Dropping it removes the channel; its pump then ends once it has yielded what was queued.
pub struct ChannelSink {
    id: u64,
    channels: Arc<Channels>,
}

impl std::fmt::Debug for ChannelSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChannelSink").field("id", &self.id).finish()
    }
}

impl Drop for ChannelSink {
    fn drop(&mut self) {
        let id = self.id;
        self.channels
            .entries
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|e| e.id != id);
    }
}

/// The producer side of every channel: formats a record once and queues it for each channel that forwards it.
pub(crate) struct ChannelsLayer {
    pub(crate) channels: Arc<Channels>,
    pub(crate) stats: Arc<crate::Stats>,
}

impl<S: Subscriber> Layer<S> for ChannelsLayer {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let meta = event.metadata();
        let entries = self.channels.read();
        let mut text: Option<String> = None;
        for entry in entries.iter() {
            if entry.cap < *meta.level() || !forwards(&entry.settings, meta.target()) {
                continue;
            }
            let text = text.get_or_insert_with(|| {
                let mut visitor = LineVisitor::default();
                event.record(&mut visitor);
                visitor.finish(meta.level(), meta.target())
            });
            let line = IrcLogLine {
                channel: entry.dest.channel.clone(),
                via: entry.dest.via.clone(),
                text: text.clone(),
            };
            match entry.tx.try_send(line) {
                Ok(()) => {}
                Err(TrySendError::Full(_)) => {
                    entry.drops.fetch_add(1, Ordering::Relaxed);
                    self.stats.irc_dropped.fetch_add(1, Ordering::Relaxed);
                }
                // The pump is gone: nobody would ever see the line or the count.
                Err(TrySendError::Closed(_)) => {}
            }
        }
    }
}
