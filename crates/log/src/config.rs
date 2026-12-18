//! Logging configuration: default level, per-target levels and sinks.
//!
//! Mirrors the `[logging]` section of `rustworld.toml`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use serde::Deserialize;

use crate::{LogError, parse_level};

/// The `[logging]` section.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LogConfig {
    /// Level for every target not listed in `targets`.
    #[serde(default = "default_level")]
    pub default: String,
    /// Target (prefix) to level, e.g. `"module::debug" = "debug"`.
    #[serde(default)]
    pub targets: BTreeMap<String, String>,
    /// Sinks (`[[logging.sink]]`).
    #[serde(default = "default_sinks")]
    pub sink: Vec<SinkConfig>,
}

impl LogConfig {
    /// Checks every level string (default, targets, sink levels) with the parser
    /// [`build`](crate::build) uses, that every irc sink's rate has `lines`, `per_secs` and
    /// `burst` of at least 1 and at most 1000 lines per second, and that no two irc sinks share
    /// both `channel` and `via`. [`build`](crate::build) and
    /// [`reload`](crate::LogHandle::reload) call it.
    pub fn validate(&self) -> Result<(), LogError> {
        let mut destinations = BTreeSet::new();
        for sink in self.sink.iter().filter(|s| s.kind == SinkKind::Irc) {
            if let (Some(channel), Some(via)) = (&sink.channel, &sink.via)
                && !destinations.insert((channel, via))
            {
                return Err(LogError::DuplicateIrcSink {
                    channel: channel.clone(),
                    via: via.clone(),
                });
            }
        }
        parse_level(&self.default)?;
        for level in self.targets.values() {
            parse_level(level)?;
        }
        for sink in &self.sink {
            if let Some(level) = &sink.level {
                parse_level(level)?;
            }
            if sink.kind == SinkKind::Irc {
                sink.rate.validate()?;
            }
        }
        Ok(())
    }
}

impl Default for LogConfig {
    fn default() -> Self {
        Self {
            default: default_level(),
            targets: BTreeMap::new(),
            sink: default_sinks(),
        }
    }
}

fn default_level() -> String {
    "info".to_owned()
}

fn default_sinks() -> Vec<SinkConfig> {
    vec![SinkConfig::console()]
}

/// One `[[logging.sink]]` entry.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SinkConfig {
    /// What the sink writes to.
    pub kind: SinkKind,
    /// Console and file sinks.
    #[serde(default)]
    pub format: Format,
    /// File sinks: the log file; rotated files get a date suffix.
    ///
    /// File sinks write through a non-blocking worker with a bounded queue. Under extreme load
    /// the queue fills and records are dropped rather than stalling the logging thread: lossy by
    /// design.
    #[serde(default)]
    pub path: Option<PathBuf>,
    /// File sinks.
    #[serde(default)]
    pub rotation: Rotation,
    /// Cap for this sink: no record more verbose than this passes. `None` means no cap for
    /// console and file sinks, and `info` for irc sinks (see [`Self::effective_level`]). A
    /// reload changes it live.
    #[serde(default)]
    pub level: Option<String>,
    /// IRC sinks: the channel to post to.
    #[serde(default)]
    pub channel: Option<String>,
    /// IRC sinks: the module instance whose pseudo-user posts.
    #[serde(default)]
    pub via: Option<String>,
    /// IRC sinks: target prefixes forwarded; empty forwards every target. A prefix matches at
    /// path boundaries only: the target itself or a target below it, so `"module"` matches
    /// `module` and `module::debug` but not `modules`. `rustworld::log` and the targets below it
    /// are never forwarded. A reload changes the list live.
    #[serde(default)]
    pub targets: Vec<String>,
    /// IRC sinks: target prefixes not forwarded, matched like `targets`. An excluded target is
    /// dropped even when a `targets` prefix matches it. A reload changes the list live.
    #[serde(default)]
    pub exclude: Vec<String>,
    /// IRC sinks: rate limit. A reload changes it live.
    #[serde(default)]
    pub rate: RateConfig,
}

impl SinkConfig {
    /// A console sink in text format with no level cap.
    pub fn console() -> Self {
        Self {
            kind: SinkKind::Console,
            format: Format::Text,
            path: None,
            rotation: Rotation::Daily,
            level: None,
            channel: None,
            via: None,
            targets: Vec::new(),
            exclude: Vec::new(),
            rate: RateConfig::default(),
        }
    }

    /// The sink's level cap: `level` if set, else none for console and file sinks and
    /// [`DEFAULT_IRC_LEVEL`] for irc sinks.
    pub fn effective_level(&self) -> Option<&str> {
        match (&self.level, self.kind) {
            (Some(level), _) => Some(level),
            (None, SinkKind::Irc) => Some(DEFAULT_IRC_LEVEL),
            (None, _) => None,
        }
    }
}

/// The level cap of an irc sink without `level`.
pub const DEFAULT_IRC_LEVEL: &str = "info";

/// Sink kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SinkKind {
    /// Standard output, with colours when it is a terminal.
    Console,
    /// A rolling log file (`path`, `rotation`).
    File,
    /// A channel, posted to by a module's pseudo-user (`channel`, `via`).
    Irc,
}

/// Output format of console and file sinks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    /// Human-readable lines.
    #[default]
    Text,
    /// One JSON object per record.
    Json,
}

/// File rotation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Rotation {
    /// A new file every day (the default).
    #[default]
    Daily,
    /// A new file every hour.
    Hourly,
    /// One file, never rotated.
    Never,
}

/// IRC sink rate limit: `lines` per `per_secs`, with a `burst`. Each is at least 1, and the
/// rate is at most [`MAX_LINES_PER_SEC`] lines per second.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RateConfig {
    /// Lines allowed per `per_secs` (default 5).
    pub lines: u32,
    /// The period `lines` refers to, in seconds (default 2).
    pub per_secs: u32,
    /// Lines that may go out at once after a quiet spell: the token bucket's size (default 10).
    pub burst: u32,
}

/// The highest rate an irc sink accepts, in lines per second.
pub const MAX_LINES_PER_SEC: u32 = 1000;

impl RateConfig {
    /// Checks that `lines`, `per_secs` and `burst` are at least 1 and the rate at most [`MAX_LINES_PER_SEC`] lines
    /// per second.
    pub fn validate(&self) -> Result<(), LogError> {
        for (field, value) in [
            ("lines", self.lines),
            ("per_secs", self.per_secs),
            ("burst", self.burst),
        ] {
            if value < 1 {
                return Err(LogError::BadRate {
                    field,
                    value,
                    reason: "must be at least 1",
                });
            }
        }
        if u64::from(self.lines) > u64::from(self.per_secs) * u64::from(MAX_LINES_PER_SEC) {
            return Err(LogError::BadRate {
                field: "lines",
                value: self.lines,
                reason: "must be at most 1000 per second (per_secs * 1000)",
            });
        }
        Ok(())
    }
}

impl Default for RateConfig {
    fn default() -> Self {
        Self {
            lines: 5,
            per_secs: 2,
            burst: 10,
        }
    }
}
