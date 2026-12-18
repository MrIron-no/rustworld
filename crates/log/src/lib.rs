//! RustWorld logging: subscriber setup, per-target levels and sinks.
//!
//! Call [`init`] once at startup with the `[logging]` config and keep the
//! returned [`LogHandle`] for runtime control. Sinks are console, rolling files (text or JSON)
//! and IRC.
//!
//! Everything is built on `tracing`. Targets form a `::`-separated hierarchy (`rustworld::<area>`, `module::<instance>`,
//! `module::<instance>::sql`); a level set for a target applies to everything below it. Every sink
//! gets its own [`EnvFilter`], built from the config's `default` and `targets` (plus runtime
//! overrides) and capped at the sink's `level`. The filters sit behind [`reload`] handles so
//! [`LogHandle::reload`] and [`LogHandle::set_level`] can swap them live.
//!
//! File sinks write through a non-blocking worker: under extreme load its queue fills and records
//! are dropped instead of stalling the code that logs. They are lossy by design.
//!
//! IRC sinks (any number, one per channel and posting module) are lossy too: each queues its
//! lines in its own bounded channel, and a full channel drops and counts them (see
//! [`irc_sink`]). Their text is sanitized of control characters, and a reload changes each
//! one's `targets`, `exclude`, `level` and `rate` live.
//!
//! Log channels are irc sinks added and removed at runtime ([`LogHandle::add_channel`], see [`channels`]): the core adds
//! the ones a module declares for its own records while the module runs.
//!
//! Module instances can also subscribe to their own log records (see [`subscribe`]).
//!
//! The targets `module::…` and `audit::…` are reserved for events built by [`runtime::emit`]: the logger drops any
//! other event under them, so no code can log as a module instance or forge an audit record (see [`runtime`]).

#![warn(missing_docs)]

pub mod channels;
pub mod check;
pub mod config;
pub mod irc_sink;
pub mod runtime;
pub mod subscribe;

use std::collections::BTreeMap;
use std::io::IsTerminal;
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock};

use tokio::sync::mpsc::Receiver;
use tracing::{Level, Subscriber};
use tracing_appender::non_blocking::WorkerGuard;
use tracing_appender::rolling::{self, RollingFileAppender};
use tracing_subscriber::filter::LevelFilter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::{EnvFilter, Layer, Registry, fmt, reload};

use crate::channels::{ChannelSink, ChannelSpec, Channels, ChannelsLayer};
use crate::config::{Format, LogConfig, Rotation, SinkConfig, SinkKind};
use crate::irc_sink::{Destination, IrcSettings, IrcSinkPump, SharedSettings};
use crate::subscribe::{
    LogRecord, LogSubscription, SubscribeFilter, SubscribeLayer, Subscriptions,
};

/// Errors from building or changing the logger.
#[derive(Debug, thiserror::Error)]
pub enum LogError {
    /// A level string is not one of `off`, `error`, `warn`, `info`, `debug` or `trace`.
    #[error("invalid log level {level:?} (expected off, error, warn, info, debug or trace)")]
    BadLevel {
        /// The rejected level string.
        level: String,
    },
    /// A target holds a character outside letters, digits and `_-:.`, or `EnvFilter` cannot parse it.
    #[error("invalid log target {target:?}: {reason}")]
    BadTarget {
        /// The rejected target.
        target: String,
        /// What is wrong with it.
        reason: String,
    },
    /// An irc sink's `rate` is out of range: a field under 1, or more than [`config::MAX_LINES_PER_SEC`] lines per
    /// second.
    #[error("irc sink: rate `{field}` {reason}, got {value}")]
    BadRate {
        /// The offending field: `lines`, `per_secs` or `burst`.
        field: &'static str,
        /// Its value.
        value: u32,
        /// The rule it breaks.
        reason: &'static str,
    },
    /// Two irc sinks share a `channel` and `via`.
    #[error("two irc sinks post to {channel} via {via}")]
    DuplicateIrcSink {
        /// The shared channel.
        channel: String,
        /// The shared posting module instance.
        via: String,
    },
    /// A sink lacks a key its kind requires (`path` for a file sink, `channel` and `via` for an irc sink), or a file
    /// sink's `path` names no file.
    #[error("{kind} sink: missing `{field}`")]
    MissingField {
        /// The sink kind: `file` or `irc`.
        kind: &'static str,
        /// The missing key.
        field: &'static str,
    },
    /// A file sink's log file could not be opened.
    /// The appender's error already says what failed and why, so it is the message's end and not a source as well
    /// (that repeated the reason in a chained error).
    #[error("file sink {path:?}: {reason}")]
    File {
        /// The configured `path`.
        path: PathBuf,
        /// Why the appender could not be built.
        reason: rolling::InitError,
    },
    /// An I/O error while setting up a sink.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// [`init`] found a global `tracing` subscriber already installed.
    #[error("a global logger is already installed: {0}")]
    AlreadyInstalled(#[from] tracing::subscriber::SetGlobalDefaultError),
}

/// Extension point for future sinks (Prometheus, Pushover, OpenTelemetry). Not used by the built-in
/// sinks (console, file, irc), which are built directly as `tracing` layers.
pub trait Sink {
    /// A short name for the sink, used in diagnostics.
    fn name(&self) -> &str;
}

/// A log line for the IRC sink, posted to `channel` by the pseudo-user of module instance `via`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IrcLogLine {
    /// The channel to post to.
    pub channel: String,
    /// The module instance whose pseudo-user posts the line.
    pub via: String,
    /// The line, already formatted and sanitized.
    pub text: String,
}

type FilterHandle = reload::Handle<EnvFilter, Registry>;
/// What a pump is built from: its line stream, its shared settings, its destination and its drop counter.
pub(crate) type PumpInput = (
    Receiver<IrcLogLine>,
    SharedSettings,
    Destination,
    Arc<AtomicU64>,
);
type BoxLayer = Box<dyn Layer<Registry> + Send + Sync>;

/// Live control of the installed logger. Cheap to clone; all clones share the same state.
///
/// Dropping the last clone flushes and stops the file writers, so keep one alive for the life
/// of the process.
#[derive(Clone)]
pub struct LogHandle {
    inner: Arc<Inner>,
}

struct Inner {
    state: Mutex<State>,
    /// Every irc sink's line stream and pump parts, in config order, handed out once by
    /// [`LogHandle::irc_lines`] or [`LogHandle::irc_pumps`]. Empty without an irc sink, and
    /// after they have been taken.
    irc: Mutex<Vec<(Receiver<IrcLogLine>, PumpParts)>>,
    /// The live log subscriptions.
    subs: Arc<Subscriptions>,
    /// The live log channels ([`LogHandle::add_channel`]).
    channels: Arc<Channels>,
    /// Raised once [`LogHandle::take_subscriber`] has handed out the [`LogSubscriber`].
    subscriber_taken: AtomicBool,
    /// Running totals of the sinks, for [`LogHandle::stats`].
    stats: Arc<Stats>,
    /// The file sinks' writers' drop counters.
    file_errors: Vec<tracing_appender::non_blocking::ErrorCounter>,
    /// Keep the non-blocking writers' worker threads alive; dropping them flushes the files.
    _guards: Vec<WorkerGuard>,
}

struct State {
    /// The config last applied (at build or reload).
    cfg: LogConfig,
    /// Runtime overrides from `set_level`; `""` overrides the default. Cleared by `reload`.
    overrides: BTreeMap<String, String>,
    sinks: Vec<SinkSlot>,
    /// The log channels' shared level filter: the config's levels without a cap (each channel caps on its own).
    channel_filter: (FilterInputs, FilterHandle),
}

struct SinkSlot {
    /// Identity of the sink; a reload only updates a slot whose identity is unchanged.
    key: SinkKey,
    /// The filter inputs this slot was last built from.
    inputs: FilterInputs,
    /// Swaps the sink's filter.
    handle: FilterHandle,
    /// The irc sink's live `targets`, `exclude` and `rate`, updated by a reload; `None` for other
    /// sinks.
    irc: Option<SharedSettings>,
}

/// What an irc sink's pump is built from besides its line stream.
struct PumpParts {
    /// Shared with the layer and the slot, so the pump sees reloaded rates.
    settings: SharedSettings,
    dest: Destination,
    drops: Arc<AtomicU64>,
}

/// What a sink's filter is built from, besides the runtime overrides.
#[derive(Clone)]
struct FilterInputs {
    default: String,
    targets: BTreeMap<String, String>,
    cap: Option<String>,
}

impl FilterInputs {
    fn of(cfg: &LogConfig, sink: &SinkConfig) -> Self {
        Self {
            default: cfg.default.clone(),
            targets: cfg.targets.clone(),
            cap: sink.effective_level().map(str::to_owned),
        }
    }

    fn build(&self, overrides: &BTreeMap<String, String>) -> Result<EnvFilter, LogError> {
        build_filter(&self.default, &self.targets, overrides, self.cap.as_deref())
    }
}

/// The parts of a sink that cannot change at runtime: a reload that changes any of them only
/// warns that the sink set changed.
#[derive(Clone, Debug, PartialEq, Eq)]
struct SinkKey {
    kind: SinkKind,
    format: Format,
    path: Option<PathBuf>,
    rotation: Rotation,
    channel: Option<String>,
    via: Option<String>,
}

impl SinkKey {
    fn of(sink: &SinkConfig) -> Self {
        let irc = sink.kind == SinkKind::Irc;
        Self {
            kind: sink.kind,
            format: sink.format,
            path: sink.path.clone(),
            rotation: sink.rotation,
            channel: sink.channel.clone().filter(|_| irc),
            via: sink.via.clone().filter(|_| irc),
        }
    }
}

/// Builds and installs the logger as the global default subscriber.
pub fn init(cfg: &LogConfig) -> Result<LogHandle, LogError> {
    let (subscriber, handle) = build(cfg)?;
    tracing::subscriber::set_global_default(subscriber)?;
    Ok(handle)
}

/// Builds the logger without installing it, e.g. for `tracing::subscriber::with_default`.
pub fn build(
    cfg: &LogConfig,
) -> Result<(impl Subscriber + Send + Sync + 'static, LogHandle), LogError> {
    cfg.validate()?;
    let no_overrides = BTreeMap::new();
    let mut layers: Vec<BoxLayer> = Vec::new();
    let mut guards = Vec::new();
    let mut slots = Vec::new();
    let mut irc_parts = Vec::new();
    let stats = Arc::new(Stats::default());
    let mut file_errors = Vec::new();

    for sink in &cfg.sink {
        let inputs = FilterInputs::of(cfg, sink);
        let filter = inputs.build(&no_overrides)?;
        let mut irc = None;
        let output: BoxLayer = match sink.kind {
            SinkKind::Console => {
                let ansi = std::io::stdout().is_terminal();
                match sink.format {
                    Format::Text => fmt::layer().with_ansi(ansi).boxed(),
                    Format::Json => fmt::layer().json().with_ansi(ansi).boxed(),
                }
            }
            // Non-blocking, hence lossy under extreme load (see the crate docs).
            SinkKind::File => {
                let path = sink.path.as_ref().ok_or(LogError::MissingField {
                    kind: "file",
                    field: "path",
                })?;
                let appender = file_appender(path, sink.rotation)?;
                let (writer, guard) = tracing_appender::non_blocking(appender);
                guards.push(guard);
                file_errors.push(writer.error_counter());
                match sink.format {
                    Format::Text => fmt::layer().with_writer(writer).with_ansi(false).boxed(),
                    Format::Json => fmt::layer().json().with_writer(writer).boxed(),
                }
            }
            SinkKind::Irc => {
                let channel = sink.channel.clone().ok_or(LogError::MissingField {
                    kind: "irc",
                    field: "channel",
                })?;
                let via = sink.via.clone().ok_or(LogError::MissingField {
                    kind: "irc",
                    field: "via",
                })?;
                let dest = Destination { channel, via };
                let drops = Arc::new(AtomicU64::new(0));
                let settings = Arc::new(RwLock::new(irc_settings(sink)));
                // The layer filters by target prefix itself; the EnvFilter handles levels.
                let (layer, rx) = irc_sink::channel(
                    dest.clone(),
                    Arc::clone(&settings),
                    Arc::clone(&drops),
                    Arc::clone(&stats),
                );
                irc_parts.push((
                    rx,
                    PumpParts {
                        settings: Arc::clone(&settings),
                        dest,
                        drops,
                    },
                ));
                irc = Some(settings);
                layer.boxed()
            }
        };
        let (filter, handle) = reload::Layer::new(filter);
        layers.push(output.with_filter(filter).boxed());
        slots.push(SinkSlot {
            key: SinkKey::of(sink),
            inputs,
            handle,
            irc,
        });
    }

    // Log channels: one layer for all of them, at the config's levels; each channel applies its own cap.
    let channels = Arc::new(Channels::default());
    let channel_inputs = FilterInputs {
        default: cfg.default.clone(),
        targets: cfg.targets.clone(),
        cap: None,
    };
    let (channel_filter, channel_handle) = reload::Layer::new(channel_inputs.build(&no_overrides)?);
    layers.push(
        ChannelsLayer {
            channels: Arc::clone(&channels),
            stats: Arc::clone(&stats),
        }
        .with_filter(channel_filter)
        .boxed(),
    );

    // Log subscriptions see records by their own filter, whatever the sinks' levels.
    let subs = Arc::new(Subscriptions::default());
    layers.push(
        SubscribeLayer {
            subs: Arc::clone(&subs),
        }
        .with_filter(SubscribeFilter {
            subs: Arc::clone(&subs),
        })
        .boxed(),
    );

    // Outermost and global (asked before any sink or subscription filter): a forged event under a reserved target
    // reaches no sink and no subscription.
    let subscriber = tracing_subscriber::registry()
        .with(layers)
        .with(runtime::ReservedTargets);
    let handle = LogHandle {
        inner: Arc::new(Inner {
            state: Mutex::new(State {
                cfg: cfg.clone(),
                overrides: BTreeMap::new(),
                sinks: slots,
                channel_filter: (channel_inputs, channel_handle),
            }),
            irc: Mutex::new(irc_parts),
            subs,
            channels,
            subscriber_taken: AtomicBool::new(false),
            stats,
            file_errors,
            _guards: guards,
        }),
    };
    Ok((subscriber, handle))
}

fn irc_settings(sink: &SinkConfig) -> IrcSettings {
    IrcSettings {
        targets: sink.targets.clone(),
        exclude: sink.exclude.clone(),
        rate: sink.rate,
    }
}

fn file_appender(
    path: &std::path::Path,
    rotation: Rotation,
) -> Result<RollingFileAppender, LogError> {
    let dir = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => std::path::Path::new("."),
    };
    let name = path.file_name().ok_or(LogError::MissingField {
        kind: "file",
        field: "path",
    })?;
    let rotation = match rotation {
        Rotation::Daily => rolling::Rotation::DAILY,
        Rotation::Hourly => rolling::Rotation::HOURLY,
        Rotation::Never => rolling::Rotation::NEVER,
    };
    RollingFileAppender::builder()
        .rotation(rotation)
        .filename_prefix(name.to_string_lossy())
        .build(dir)
        .map_err(|reason| LogError::File {
            path: path.to_owned(),
            reason,
        })
}

/// Parses a level string: `off`, `error`, `warn`, `info`, `debug` or `trace`.
pub fn parse_level(level: &str) -> Result<LevelFilter, LogError> {
    LevelFilter::from_str(level).map_err(|_| LogError::BadLevel {
        level: level.to_owned(),
    })
}

/// The less verbose of `level` and `cap`.
fn capped(level: LevelFilter, cap: Option<LevelFilter>) -> LevelFilter {
    cap.map_or(level, |cap| level.min(cap))
}

/// Builds a sink's filter: `default` and `targets`, with `overrides` on top (`""` overrides the
/// default), every level capped at `cap`.
fn build_filter(
    default: &str,
    targets: &BTreeMap<String, String>,
    overrides: &BTreeMap<String, String>,
    cap: Option<&str>,
) -> Result<EnvFilter, LogError> {
    let cap = cap.map(parse_level).transpose()?;
    let default = overrides.get("").map_or(default, String::as_str);
    let mut filter = EnvFilter::default().add_directive(capped(parse_level(default)?, cap).into());

    let merged = targets
        .iter()
        .chain(overrides.iter())
        .filter(|(target, _)| !target.is_empty());
    let mut levels = BTreeMap::new();
    for (target, level) in merged {
        levels.insert(target.as_str(), level.as_str());
    }
    for (target, level) in levels {
        let level = capped(parse_level(level)?, cap);
        filter = filter.add_directive(directive(target, level)?);
    }
    Ok(filter)
}

fn directive(
    target: &str,
    level: LevelFilter,
) -> Result<tracing_subscriber::filter::Directive, LogError> {
    // Reject anything EnvFilter would read as span or field syntax rather than a target.
    if let Some(bad) = target
        .chars()
        .find(|c| !(c.is_alphanumeric() || "_-:.".contains(*c)))
    {
        return Err(LogError::BadTarget {
            target: target.to_owned(),
            reason: format!("character {bad:?} not allowed"),
        });
    }
    format!("{target}={level}")
        .parse()
        .map_err(
            |e: tracing_subscriber::filter::ParseError| LogError::BadTarget {
                target: target.to_owned(),
                reason: e.to_string(),
            },
        )
}

impl LogHandle {
    fn state(&self) -> MutexGuard<'_, State> {
        // A panic while holding the lock leaves the state consistent enough to keep logging.
        self.inner.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Applies a new `[logging]` config: swaps every sink's filter (and so its `level`) and drops
    /// runtime overrides. For each irc sink it also swaps the `targets` and `exclude` prefixes
    /// and the `rate`, live. Sinks are matched by position.
    ///
    /// Sinks cannot be added, removed or changed at runtime. If the sink set changed (count, or
    /// any sink's kind, format, path, rotation, channel or via), this logs a warning and updates
    /// only the sinks that still match by position.
    ///
    /// Failure-atomic: on error nothing changes, runtime overrides included.
    pub fn reload(&self, cfg: &LogConfig) -> Result<(), LogError> {
        cfg.validate()?;
        let no_overrides = BTreeMap::new();
        let sink_set_changed = {
            let mut state = self.state();
            let changed = cfg.sink.len() != state.sinks.len()
                || cfg
                    .sink
                    .iter()
                    .zip(&state.sinks)
                    .any(|(sink, slot)| SinkKey::of(sink) != slot.key);

            // Phase 1, fallible and pure: the new inputs and filter of every slot, and the irc
            // sink's new settings. Unmatched slots keep their inputs and settings but still lose
            // the runtime overrides.
            let mut staged = Vec::with_capacity(state.sinks.len());
            for (i, slot) in state.sinks.iter().enumerate() {
                let matched = cfg.sink.get(i).filter(|s| SinkKey::of(s) == slot.key);
                let inputs = match matched {
                    Some(sink) => FilterInputs::of(cfg, sink),
                    None => slot.inputs.clone(),
                };
                let filter = inputs.build(&no_overrides)?;
                let irc = matched.filter(|_| slot.irc.is_some()).map(irc_settings);
                staged.push((inputs, filter, irc));
            }
            let channel_inputs = FilterInputs {
                default: cfg.default.clone(),
                targets: cfg.targets.clone(),
                cap: None,
            };
            let channel_filter = channel_inputs.build(&no_overrides)?;

            // Phase 2, infallible: commit.
            for (slot, (inputs, filter, irc)) in state.sinks.iter_mut().zip(staged) {
                slot.inputs = inputs;
                swap(&slot.handle, filter);
                if let (Some(shared), Some(settings)) = (&slot.irc, irc) {
                    *shared.write().unwrap_or_else(|e| e.into_inner()) = settings;
                }
            }
            swap(&state.channel_filter.1, channel_filter);
            state.channel_filter.0 = channel_inputs;
            state.cfg = cfg.clone();
            state.overrides.clear();
            changed
        };
        if sink_set_changed {
            tracing::warn!(target: "rustworld::log", "sink set changed; restart to apply");
        }
        Ok(())
    }

    /// Sets a runtime level for `target` (`""` for the default) on every sink, still capped at
    /// each sink's level. Not persisted; kept until the next [`reload`](Self::reload).
    ///
    /// Failure-atomic: on error nothing changes.
    pub fn set_level(&self, target: &str, level: &str) -> Result<(), LogError> {
        let level_filter = parse_level(level)?;
        if !target.is_empty() {
            directive(target, level_filter)?;
        }
        let mut state = self.state();
        let mut overrides = state.overrides.clone();
        overrides.insert(target.to_owned(), level_filter.to_string().to_lowercase());

        // Phase 1, fallible and pure: every slot's new filter.
        let filters = state
            .sinks
            .iter()
            .map(|slot| slot.inputs.build(&overrides))
            .collect::<Result<Vec<_>, _>>()?;
        let channel_filter = state.channel_filter.0.build(&overrides)?;

        // Phase 2, infallible: commit.
        for (slot, filter) in state.sinks.iter().zip(filters) {
            swap(&slot.handle, filter);
        }
        swap(&state.channel_filter.1, channel_filter);
        state.overrides = overrides;
        Ok(())
    }

    /// The effective target-to-level map: config targets plus runtime overrides, with `""`
    /// holding the default level.
    pub fn levels(&self) -> BTreeMap<String, String> {
        levels_of(&self.inner)
    }

    /// A read-only view of the levels, which cannot change them: what the core gives modules
    /// without the control grant.
    pub fn level_view(&self) -> LogLevels {
        LogLevels {
            inner: Arc::clone(&self.inner),
        }
    }

    /// Takes every irc sink's raw line stream, in config order, without rate limiting or drop
    /// reports. Take-once: the first call to this or [`irc_pumps`](Self::irc_pumps), across all
    /// clones, gets them; later calls get an empty list, as does a config without irc sinks.
    ///
    /// Most callers want [`irc_pumps`](Self::irc_pumps) instead: with the raw streams nothing
    /// limits the rate, and lines dropped on a full channel are counted but never reported.
    ///
    /// An irc sink forwards only records whose target is one of its own `targets` prefixes or
    /// lies below one (`prefix::…`; all targets if the list is empty) and matches none of its
    /// `exclude` prefixes, and never `rustworld::log` or anything below it, on top of its level
    /// filter. A reload swaps the prefixes and the level filter live.
    pub fn irc_lines(&self) -> Vec<Receiver<IrcLogLine>> {
        self.take_irc().into_iter().map(|(rx, _)| rx).collect()
    }

    /// Takes every irc sink's line stream, in config order, each wrapped in an [`IrcSinkPump`]
    /// with the sink's rate (following reloads) and drop reports. Take-once, shared with
    /// [`irc_lines`](Self::irc_lines). Run one task per pump: each sink is limited separately.
    ///
    /// A drop report waits behind a line parked for a token, and drops after the channel has
    /// closed are not reported (see [`IrcSinkPump`]).
    pub fn irc_pumps(&self) -> Vec<IrcSinkPump> {
        self.take_irc()
            .into_iter()
            .map(|(rx, parts)| {
                let stats = Arc::clone(&self.inner.stats);
                IrcSinkPump::new(rx, parts.settings, parts.dest, parts.drops, stats)
            })
            .collect()
    }

    fn take_irc(&self) -> Vec<(Receiver<IrcLogLine>, PumpParts)> {
        std::mem::take(&mut *self.inner.irc.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// Adds a log channel (see [`channels`]): an irc sink posting to `spec.channel` via `spec.via` until the returned
    /// [`ChannelSink`] is dropped. Run the returned [`IrcSinkPump`] on a task of its own, like a configured irc sink's.
    ///
    /// Refused if `spec.level` or `spec.rate` is invalid, or if a configured irc sink or another live channel already
    /// posts to the same channel via the same instance ([`LogError::DuplicateIrcSink`]).
    pub fn add_channel(&self, spec: ChannelSpec) -> Result<(ChannelSink, IrcSinkPump), LogError> {
        let cap = parse_level(&spec.level)?;
        spec.rate.validate()?;
        // Under the state lock, so that two adds of one destination cannot both pass the check.
        let state = self.state();
        let configured = state.cfg.sink.iter().any(|s| {
            s.kind == SinkKind::Irc
                && s.channel.as_deref() == Some(spec.channel.as_str())
                && s.via.as_deref() == Some(spec.via.as_str())
        });
        if configured || self.inner.channels.has(&spec.channel, &spec.via) {
            return Err(LogError::DuplicateIrcSink {
                channel: spec.channel,
                via: spec.via,
            });
        }
        let (sink, (rx, settings, dest, drops)) = self.inner.channels.add(spec, cap);
        drop(state);
        let pump = IrcSinkPump::new(rx, settings, dest, drops, Arc::clone(&self.inner.stats));
        Ok((sink, pump))
    }

    /// The number of live log channels.
    pub fn channels(&self) -> usize {
        self.inner.channels.len()
    }

    /// Takes the [`LogSubscriber`], the one way to subscribe a module instance to its log records. Take-once: the
    /// first call across all clones gets it, later calls get `None`. The core takes it when it starts and subscribes
    /// each module to its own instance only, so code holding a `LogHandle` cannot read another module's records.
    pub fn take_subscriber(&self) -> Option<LogSubscriber> {
        (!self.inner.subscriber_taken.swap(true, Ordering::SeqCst)).then(|| LogSubscriber {
            subs: Arc::clone(&self.inner.subs),
        })
    }

    /// The number of live log subscriptions.
    pub fn subscriptions(&self) -> usize {
        self.inner.subs.len()
    }

    /// Running totals of the sinks since the logger was built: lines dropped by IRC and file sinks, and lines IRC
    /// sinks handed out for posting.
    pub fn stats(&self) -> LogStats {
        LogStats {
            irc_dropped: self.inner.stats.irc_dropped.load(Ordering::Relaxed),
            file_dropped: self
                .inner
                .file_errors
                .iter()
                .map(|e| u64::try_from(e.dropped_lines()).unwrap_or(u64::MAX))
                .sum(),
            irc_sent: self.inner.stats.irc_sent.load(Ordering::Relaxed),
        }
    }
}

/// Running totals of the logger's sinks ([`LogHandle::stats`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LogStats {
    /// Lines IRC sinks dropped because their queue was full (their rate limit held lines back).
    pub irc_dropped: u64,
    /// Lines file sinks dropped because their writer fell behind.
    pub file_dropped: u64,
    /// Lines IRC sinks handed out for posting, drop reports included.
    pub irc_sent: u64,
}

/// The counters behind [`LogStats`], shared with the IRC sinks.
#[derive(Debug, Default)]
pub(crate) struct Stats {
    pub(crate) irc_dropped: AtomicU64,
    pub(crate) irc_sent: AtomicU64,
}

/// The effective levels of every target, read-only (see [`LogHandle::level_view`]). Cheap to
/// clone; follows reloads and runtime overrides.
#[derive(Clone)]
pub struct LogLevels {
    inner: Arc<Inner>,
}

impl LogLevels {
    /// The same map as [`LogHandle::levels`].
    pub fn levels(&self) -> BTreeMap<String, String> {
        levels_of(&self.inner)
    }
}

impl std::fmt::Debug for LogLevels {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LogLevels").finish_non_exhaustive()
    }
}

fn levels_of(inner: &Inner) -> BTreeMap<String, String> {
    // A panic while holding the lock leaves the state consistent enough to read.
    let state = inner.state.lock().unwrap_or_else(|e| e.into_inner());
    let mut levels = state.cfg.targets.clone();
    levels.insert(String::new(), state.cfg.default.clone());
    levels.extend(state.overrides.iter().map(|(t, l)| (t.clone(), l.clone())));
    levels
}

/// Subscribes module instances to their log records (see [`subscribe`]); handed out once by
/// [`LogHandle::take_subscriber`].
pub struct LogSubscriber {
    subs: Arc<Subscriptions>,
}

impl LogSubscriber {
    /// Subscribes module `instance` to its own log records at `min_level` or above (see
    /// [`subscribe`]). Records arrive on the receiver; dropping the [`LogSubscription`]
    /// unsubscribes and closes it. Never blocks a logging thread: a full queue drops records.
    pub fn subscribe(
        &self,
        instance: &str,
        min_level: Level,
    ) -> (LogSubscription, Receiver<LogRecord>) {
        self.subs.subscribe(instance, min_level)
    }
}

impl std::fmt::Debug for LogSubscriber {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LogSubscriber").finish_non_exhaustive()
    }
}

fn swap(handle: &FilterHandle, filter: EnvFilter) {
    // Fails only if the subscriber is gone, in which case there is nothing left to filter.
    let _ = handle.reload(filter);
}
