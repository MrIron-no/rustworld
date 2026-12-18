//! IRC log sinks: each forwards log lines to a channel through a module pseudo-user, rate limited.
//!
//! There may be several irc sinks; each has its own layer, channel, token bucket and drop
//! counter, so a busy sink never slows or drops lines of another.
//!
//! The producer side is `IrcLayer` (crate-private), a `tracing` layer that formats matching records and pushes
//! them into a bounded channel without ever blocking: when the channel is full the line is
//! dropped and counted. The consumer side is [`IrcSinkPump`], which applies the sink's token
//! bucket and every 60 s reports how many lines were dropped.
//!
//! The sink never logs about itself: records from `rustworld::log` and below are not forwarded,
//! so a failure while posting log lines cannot feed back into the channel it is posting to.
//!
//! Text is sanitized before it is queued: CR, LF, NUL, every other C0 control and DEL become a
//! space, so a logged value can never end the line and inject an IRC command. The IRC formatting
//! codes (bold, color, reset, reverse, italic, underline) are kept.
//!
//! A sink's `targets`, `exclude` and `rate` live in shared settings that
//! [`LogHandle::reload`](crate::LogHandle::reload) updates, so they change live (its `level` is
//! part of its level filter, which a reload swaps too).

use std::fmt::{self, Write as _};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock, RwLockReadGuard};
use std::time::Duration;

use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::mpsc::{self, Receiver, Sender};
use tokio::time::Instant;
use tracing::field::{Field, Visit};
use tracing::{Event, Subscriber};
use tracing_subscriber::Layer;
use tracing_subscriber::layer::Context;

use crate::IrcLogLine;
use crate::config::RateConfig;

/// Capacity of the channel between the layer and the pump.
pub const CHANNEL_CAPACITY: usize = 256;
/// Maximum length of a line's text in bytes, the ellipsis of a truncated line included.
pub const MAX_LINE_BYTES: usize = 400;
/// How often the pump reports dropped lines (only when there were any).
pub const DROP_REPORT_INTERVAL: Duration = Duration::from_secs(60);
/// Records with this target, or a target below it (`rustworld::log::…`), are never forwarded, so
/// the sink never logs about itself.
const SELF_TARGET: &str = "rustworld::log";
const ELLIPSIS: char = '…';
/// IRC formatting codes kept by [`sanitize`]: bold, color, reset, reverse, italic, underline.
const FORMATTING_CODES: [char; 6] = ['\x02', '\x03', '\x0f', '\x16', '\x1d', '\x1f'];

/// The irc sink settings that a reload can change, shared by the layer, the pump and the handle.
///
/// Behind a std [`RwLock`] that is never held across an `.await`.
#[derive(Clone, Debug)]
pub(crate) struct IrcSettings {
    /// Target prefixes forwarded; empty forwards every target. See [`matches_prefix`].
    pub(crate) targets: Vec<String>,
    /// Target prefixes never forwarded, even when `targets` matches them.
    pub(crate) exclude: Vec<String>,
    pub(crate) rate: RateConfig,
}

pub(crate) type SharedSettings = Arc<RwLock<IrcSettings>>;

pub(crate) fn read(settings: &RwLock<IrcSettings>) -> RwLockReadGuard<'_, IrcSettings> {
    // The settings are plain data, consistent even if a writer panicked.
    settings.read().unwrap_or_else(|e| e.into_inner())
}

/// Whether `target` is `prefix` itself or lies below it (`prefix::…`). `rustworld` matches
/// `rustworld::core` but not `rustworldx`.
pub(crate) fn matches_prefix(target: &str, prefix: &str) -> bool {
    target
        .strip_prefix(prefix)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with("::"))
}

/// Where the sink posts: the channel and the module instance whose pseudo-user posts there.
#[derive(Clone, Debug)]
pub(crate) struct Destination {
    pub(crate) channel: String,
    pub(crate) via: String,
}

/// Creates the layer and the receiving end of its channel, sharing `settings` and `drops`.
pub(crate) fn channel(
    dest: Destination,
    settings: SharedSettings,
    drops: Arc<AtomicU64>,
    stats: Arc<crate::Stats>,
) -> (IrcLayer, Receiver<IrcLogLine>) {
    let (tx, rx) = mpsc::channel(CHANNEL_CAPACITY);
    let layer = IrcLayer {
        tx,
        dest,
        settings,
        drops,
        stats,
    };
    (layer, rx)
}

/// The producer side: formats records whose target matches the sink's prefixes and queues them.
pub(crate) struct IrcLayer {
    tx: Sender<IrcLogLine>,
    dest: Destination,
    /// Holds the target prefixes forwarded.
    settings: SharedSettings,
    drops: Arc<AtomicU64>,
    /// The logger's running totals.
    stats: Arc<crate::Stats>,
}

impl IrcLayer {
    /// Whether a record with `target` is forwarded: never `rustworld::log` or below it, nor a
    /// target matching an `exclude` prefix, and otherwise when the prefix list is empty or
    /// `target` matches one of its prefixes at a path boundary (see [`matches_prefix`]).
    fn forwards(&self, target: &str) -> bool {
        forwards(&self.settings, target)
    }
}

/// Whether a sink with `settings` forwards a record with `target`: never `rustworld::log` or below it, nor a target
/// matching an `exclude` prefix, and otherwise when the prefix list is empty or `target` matches one of its prefixes
/// at a path boundary (see [`matches_prefix`]).
pub(crate) fn forwards(settings: &RwLock<IrcSettings>, target: &str) -> bool {
    if matches_prefix(target, SELF_TARGET) {
        return false;
    }
    let settings = read(settings);
    if settings.exclude.iter().any(|p| matches_prefix(target, p)) {
        return false;
    }
    settings.targets.is_empty() || settings.targets.iter().any(|p| matches_prefix(target, p))
}

impl<S: Subscriber> Layer<S> for IrcLayer {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let meta = event.metadata();
        if !self.forwards(meta.target()) {
            return;
        }
        let mut visitor = LineVisitor::default();
        event.record(&mut visitor);
        let line = IrcLogLine {
            channel: self.dest.channel.clone(),
            via: self.dest.via.clone(),
            text: visitor.finish(meta.level(), meta.target()),
        };
        match self.tx.try_send(line) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => {
                self.drops.fetch_add(1, Ordering::Relaxed);
                self.stats.irc_dropped.fetch_add(1, Ordering::Relaxed);
            }
            // The pump is gone: nobody would ever see the line or the count.
            Err(TrySendError::Closed(_)) => {}
        }
    }
}

/// Collects the `message` field and the other fields as `k=v`, in recording order.
#[derive(Default)]
pub(crate) struct LineVisitor {
    message: String,
    fields: String,
}

impl LineVisitor {
    /// The message followed by the fields, sanitized but not truncated.
    pub(crate) fn text(self) -> String {
        let mut text = self.message + &self.fields;
        sanitize(&mut text);
        text
    }

    pub(crate) fn finish(self, level: &tracing::Level, target: &str) -> String {
        let mut text = format!("[{level}] {target}: {}{}", self.message, self.fields);
        sanitize(&mut text);
        truncate(&mut text, MAX_LINE_BYTES);
        text
    }
}

impl Visit for LineVisitor {
    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.message = value.to_owned();
        } else {
            let _ = write!(self.fields, " {}={value}", field.name());
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        if field.name() == "message" {
            self.message = format!("{value:?}");
        } else {
            let _ = write!(self.fields, " {}={value:?}", field.name());
        }
    }
}

/// Replaces every C0 control (CR, LF and NUL included) and DEL with a space, one char for one
/// char, except the IRC formatting codes in [`FORMATTING_CODES`].
fn sanitize(text: &mut String) {
    let unsafe_char =
        |c: char| (c.is_ascii_control() || c == '\x7f') && !FORMATTING_CODES.contains(&c);
    if text.contains(unsafe_char) {
        *text = text
            .chars()
            .map(|c| if unsafe_char(c) { ' ' } else { c })
            .collect();
    }
}

/// Cuts `text` to at most `max` bytes on a char boundary, ending a cut text with `…`.
pub(crate) fn truncate(text: &mut String, max: usize) {
    if text.len() <= max {
        return;
    }
    let mut cut = max - ELLIPSIS.len_utf8();
    while !text.is_char_boundary(cut) {
        cut -= 1;
    }
    text.truncate(cut);
    text.push(ELLIPSIS);
}

/// The consumer side: yields the sink's lines at the configured rate, plus a report of dropped
/// lines every 60 s when there were any.
///
/// The rate is re-read before every token is taken, so a reload changing it takes effect at the
/// next line (a line already waiting for a token under the old rate finishes that wait first).
///
/// The drop report is queued like any other line: when it is due while a line is parked waiting
/// for a token, it comes after that line. Lines dropped after the channel has closed (the pump
/// gone) are not counted, and drops counted since the last report are not reported once the
/// logger is gone and [`next_line`](Self::next_line) returns `None`.
pub struct IrcSinkPump {
    rx: Receiver<IrcLogLine>,
    dest: Destination,
    settings: SharedSettings,
    drops: Arc<AtomicU64>,
    /// The logger's running totals.
    stats: Arc<crate::Stats>,
    /// When drops are next checked and reported.
    next_report: Instant,
    /// A line received but not yet released by the limiter; keeps `next_line` cancel-safe.
    pending: Option<IrcLogLine>,
    bucket: TokenBucket,
}

impl IrcSinkPump {
    pub(crate) fn new(
        rx: Receiver<IrcLogLine>,
        settings: SharedSettings,
        dest: Destination,
        drops: Arc<AtomicU64>,
        stats: Arc<crate::Stats>,
    ) -> Self {
        let rate = read(&settings).rate;
        Self {
            rx,
            dest,
            settings,
            drops,
            stats,
            next_report: Instant::now() + DROP_REPORT_INTERVAL,
            pending: None,
            bucket: TokenBucket::new(rate),
        }
    }

    /// The next line to post, waiting for one and then for the rate limit. `None` once the
    /// logger is gone and every queued line has been yielded.
    ///
    /// Cancel-safe: a line received before the future is dropped is yielded by the next call.
    pub async fn next_line(&mut self) -> Option<IrcLogLine> {
        if self.pending.is_none() {
            self.pending = Some(self.receive().await?);
        }
        self.bucket.take(&self.settings).await;
        let line = self.pending.take();
        if line.is_some() {
            self.stats.irc_sent.fetch_add(1, Ordering::Relaxed);
        }
        line
    }

    /// The next queued line or drop report, without rate limiting.
    async fn receive(&mut self) -> Option<IrcLogLine> {
        loop {
            tokio::select! {
                biased;
                () = tokio::time::sleep_until(self.next_report) => {
                    self.next_report = Instant::now() + DROP_REPORT_INTERVAL;
                    let dropped = self.drops.swap(0, Ordering::Relaxed);
                    if dropped > 0 {
                        return Some(IrcLogLine {
                            channel: self.dest.channel.clone(),
                            via: self.dest.via.clone(),
                            text: format!("[WARN] {SELF_TARGET}: {dropped} log lines dropped"),
                        });
                    }
                }
                line = self.rx.recv() => return line,
            }
        }
    }
}

/// `burst` tokens to start with, refilled at one token per `per_secs / lines`.
struct TokenBucket {
    /// The rate the bucket was built for.
    rate: RateConfig,
    tokens: u32,
    burst: u32,
    period: Duration,
    /// When the last token was credited (or the bucket was last seen full).
    last: Instant,
}

impl TokenBucket {
    fn new(rate: RateConfig) -> Self {
        // The config is validated to be at least 1 everywhere; guard anyway.
        let burst = rate.burst.max(1);
        // At least 1 ns, so `refill` never divides by zero, whatever the rate.
        let period = (Duration::from_secs(u64::from(rate.per_secs.max(1))) / rate.lines.max(1))
            .max(Duration::from_nanos(1));
        Self {
            rate,
            tokens: burst,
            burst,
            period,
            last: Instant::now(),
        }
    }

    /// Switches to `rate` if it differs from the bucket's, keeping the tokens earned so far
    /// (capped at the new burst).
    fn set_rate(&mut self, rate: RateConfig, now: Instant) {
        if rate == self.rate {
            return;
        }
        self.refill(now);
        let tokens = self.tokens;
        *self = Self::new(rate);
        self.tokens = tokens.min(self.burst);
        self.last = now;
    }

    fn refill(&mut self, now: Instant) {
        if self.tokens >= self.burst {
            // A full bucket banks no time.
            self.last = now;
            return;
        }
        let earned = now.saturating_duration_since(self.last).as_nanos() / self.period.as_nanos();
        let room = self.burst - self.tokens;
        match u32::try_from(earned) {
            Ok(earned) if earned < room => {
                self.tokens += earned;
                self.last += self.period * earned;
            }
            _ => {
                self.tokens = self.burst;
                self.last = now;
            }
        }
    }

    /// Waits for a token and takes it, at the rate currently in `settings`.
    async fn take(&mut self, settings: &RwLock<IrcSettings>) {
        loop {
            let now = Instant::now();
            let rate = read(settings).rate;
            self.set_rate(rate, now);
            self.refill(now);
            if self.tokens > 0 {
                self.tokens -= 1;
                return;
            }
            tokio::time::sleep_until(self.last + self.period).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_blanks_controls_and_keeps_formatting_codes() {
        let mut text =
            "a\r\nPRIVMSG #x :evil\0\x01\x07\x1b\x7f\x02\x03\x0f\x16\x1d\x1fé".to_owned();
        sanitize(&mut text);
        assert_eq!(text, "a  PRIVMSG #x :evil     \x02\x03\x0f\x16\x1d\x1fé");
    }

    #[test]
    fn matches_prefix_respects_path_boundaries() {
        assert!(matches_prefix("rustworld::log", "rustworld::log"));
        assert!(matches_prefix("rustworld::log::irc", "rustworld::log"));
        assert!(!matches_prefix("rustworld::logger", "rustworld::log"));
        assert!(!matches_prefix("rustworld", "rustworld::log"));
        assert!(matches_prefix("module::debug::sql", "module"));
    }

    #[tokio::test(start_paused = true)]
    async fn bucket_period_never_rounds_to_zero() {
        let rate = RateConfig {
            lines: u32::MAX,
            per_secs: 1,
            burst: 2,
        };
        let mut bucket = TokenBucket::new(rate);
        assert!(bucket.period >= Duration::from_nanos(1));
        let settings = RwLock::new(IrcSettings {
            targets: Vec::new(),
            exclude: Vec::new(),
            rate,
        });
        // Drains the burst, then refills: would divide by zero with a zero period.
        for _ in 0..4 {
            bucket.take(&settings).await;
        }
        tokio::time::advance(Duration::from_secs(1)).await;
        bucket.refill(Instant::now());
        assert_eq!(bucket.tokens, 2);
    }

    #[tokio::test(start_paused = true)]
    async fn set_rate_keeps_tokens_capped_at_the_new_burst() {
        let slow = RateConfig {
            lines: 1,
            per_secs: 10,
            burst: 8,
        };
        let mut bucket = TokenBucket::new(slow);
        bucket.tokens = 5;
        bucket.set_rate(RateConfig { burst: 3, ..slow }, Instant::now());
        assert_eq!((bucket.tokens, bucket.burst), (3, 3));
        bucket.set_rate(RateConfig { burst: 10, ..slow }, Instant::now());
        assert_eq!((bucket.tokens, bucket.burst), (3, 10));
    }

    #[test]
    fn truncate_leaves_short_text_alone() {
        let mut text = "short".to_owned();
        truncate(&mut text, MAX_LINE_BYTES);
        assert_eq!(text, "short");
    }

    #[test]
    fn truncate_cuts_at_a_char_boundary() {
        let mut text = format!("{}é{}", "a".repeat(396), "z".repeat(10));
        truncate(&mut text, MAX_LINE_BYTES);
        assert_eq!(text, format!("{}…", "a".repeat(396)));
        assert_eq!(text.len(), 399);
    }
}
