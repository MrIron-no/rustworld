//! Logging: the module's span, structured log events, log subscriptions and the logger's levels and control.

use std::sync::atomic::Ordering;

use rustworld_log::{LogHandle, LogLevels};

use crate::logevent::emit_message;

use super::{Ctx, HostRequest};

/// Whether `sub` may follow `module::<instance>::` in a [`Ctx::log_event`] target.
fn valid_sub_target(sub: &str) -> bool {
    !sub.is_empty()
        && sub
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

impl Ctx {
    /// Subscribes the module to its own log records: from then on, every record whose target is `module::<instance>`
    /// or lies below it (`module::<instance>::…`) at `min_level` or above arrives as `NetEvent::LogRecord`, whatever
    /// the configured log levels. Subscribing again replaces the level. The subscription ends when the module is
    /// unloaded (or reloaded). `false` if logging is not available or the host queue is full. Needs no `control`.
    ///
    /// Lossy: up to 256 records queue per module; more are dropped and counted in `ModuleStatus::log_dropped`. Records
    /// also leave a reserve in the inbox for network events: one is only queued while more than max(8, inbox / 4)
    /// slots are free, and is otherwise dropped and counted in `log_dropped` too. A noisy subscription therefore cannot
    /// make the module drop deltas (and be resynced) or overflow its inbox. `text` is cut to 4096 bytes (ending `…`).
    ///
    /// Records the module logs (on its own task) while handling a `LogRecord` are not delivered back to it, so
    /// reacting to a record by logging cannot loop. Tasks spawned from that handler are not shielded: what they log
    /// is delivered again, so do not log from them in reaction to a record.
    pub fn subscribe_log(&self, min_level: tracing::Level) -> bool {
        let parts = &self.inner.parts;
        if !parts.log_subscribe {
            return false;
        }
        self.send(HostRequest::SubscribeLog {
            instance: parts.instance.clone(),
            generation: parts.generation,
            min_level,
        })
    }

    /// Logs `text` at `level` under the module's own target: `module::<instance>`, or `module::<instance>::<sub>` with
    /// `sub_target`. `text` is the record's `message` field. This is the way to reach those targets (the `tracing`
    /// macros fix their target at compile time), and so the log sinks and [`Ctx::subscribe_log`] that select them.
    ///
    /// A `sub_target` must be one or more of `[a-z0-9_]`, so a module cannot log under another module's target. An
    /// invalid one is not used: the record goes to `module::<instance>`, and the first time this context meets one it
    /// warns there. Use a small fixed set of sub-targets (constants such as `"limits"`), never values taken from
    /// network data: every distinct target and level registers a log callsite that lives for the rest of the process.
    pub fn log_event(&self, level: tracing::Level, sub_target: Option<&str>, text: &str) {
        let instance = &self.inner.parts.instance;
        let target = match sub_target {
            Some(sub) if valid_sub_target(sub) => format!("module::{instance}::{sub}"),
            Some(sub) => {
                let target = format!("module::{instance}");
                if !self
                    .inner
                    .bad_sub_target_warned
                    .swap(true, Ordering::Relaxed)
                {
                    let warning =
                        format!("invalid log sub-target {sub:?} ignored (allowed: [a-z0-9_]+)");
                    emit_message(&target, tracing::Level::WARN, &warning);
                }
                target
            }
            None => format!("module::{instance}"),
        };
        emit_message(&target, level, text);
    }

    /// The module's tracing span (`module`, field `instance`).
    pub fn log(&self) -> &tracing::Span {
        &self.inner.span
    }

    /// The logger's live control (levels, reload), if installed and the module's config grants `control`; `None`
    /// otherwise. Every module can still subscribe to its own records with [`Ctx::subscribe_log`].
    pub fn logging(&self) -> Option<LogHandle> {
        self.inner.parts.logging.clone()
    }

    /// The effective log levels, read-only, if a logger is installed. Every module gets it; changing levels needs
    /// [`Ctx::logging`] (the control grant).
    pub fn log_levels(&self) -> Option<LogLevels> {
        self.inner.parts.log_levels.clone()
    }
}
