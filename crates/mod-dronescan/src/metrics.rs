//! The module's metrics, registered through [`Ctx::metrics`] and exported as `rustworld_module_dronescan_<name>` with
//! an `instance` label.
//!
//! | Name | Type | Labels | What |
//! |---|---|---|---|
//! | `commands_total` | counter | `command`, `outcome` | Commands from users, by name (lower case; `unknown` for an unknown word): `ok` ran, `refused` the user's level is too low |
//! | `calibrations_total` | counter | | Calibrations of the nick scores (at `Ready`, `Resync` and every `recalibrate_interval`) |
//! | `drone_reports_total` | counter | `trigger` | Drone channels reported, by what checked them: `calibration`, `recalibration`, `recheck` (SET, RESET), `join`, `nick` |
//! | `drone_channels_active` | gauge | | Channels on the active list |
//! | `join_floods_total` | counter | | Channels found join flooded (each time one reaches `jc_cutoff` joins in a window) |
//! | `glines_queued_total` | counter | | G-lines added to the G-line queue |
//! | `glines_sent_total` | counter | | G-lines sent from the queue |
//! | `gline_queue_length` | gauge | | G-lines waiting in the queue |
//! | `spam_matches_total` | counter | `event_type` | Spam events that matched a text: `text` (a TEXT pattern matched), `text_repeat` (a TEXT_REPEAT text reached its count) |
//! | `spam_rule_fires_total` | counter | | Spam rules that reached their threshold |
//! | `spam_actions_total` | counter | `action`, `outcome` | Spam actions run, by `action` (`gline`, `kill`): `done` (G-line queued, kill sent), `skipped` (no address to G-line; the user gone or a channel service), `failed` (the kill not submitted) |
//!
//! No family is labelled by channel or nick. Every helper registers its family again, which returns the one `init`
//! registered (see [`rustworld_core::metrics`]); a family that cannot be registered is skipped, never an error of the
//! module.

use rustworld_core::Ctx;

pub(crate) type Family = (&'static str, &'static str, &'static [&'static str]);

const COMMANDS: Family = (
    "commands",
    "Commands from users by name and outcome (ok, refused)",
    &["command", "outcome"],
);
const CALIBRATIONS: Family = ("calibrations", "Calibrations of the nick scores", &[]);
const REPORTS: Family = (
    "drone_reports",
    "Drone channels reported, by trigger (calibration, recalibration, recheck, join, nick)",
    &["trigger"],
);
pub(crate) const ACTIVE: Family = ("drone_channels_active", "Channels on the active list", &[]);
const JOIN_FLOODS: Family = ("join_floods", "Channels found join flooded", &[]);
const GLINES_QUEUED: Family = ("glines_queued", "G-lines added to the G-line queue", &[]);
const GLINES_SENT: Family = ("glines_sent", "G-lines sent from the G-line queue", &[]);
pub(crate) const QUEUE_LENGTH: Family = (
    "gline_queue_length",
    "G-lines waiting in the G-line queue",
    &[],
);
pub(crate) const SPAM_MATCHES: Family = (
    "spam_matches",
    "Spam events that matched a text, by event type (text, text_repeat)",
    &["event_type"],
);
pub(crate) const SPAM_FIRES: Family = (
    "spam_rule_fires",
    "Spam rules that reached their threshold",
    &[],
);
pub(crate) const SPAM_ACTIONS: Family = (
    "spam_actions",
    "Spam actions run, by action (gline, kill) and outcome (done, skipped, failed)",
    &["action", "outcome"],
);

/// Registers every family, so a scrape shows them from the start; logs one that cannot be registered.
pub(crate) fn register(ctx: &Ctx) {
    let counters = [
        COMMANDS,
        CALIBRATIONS,
        REPORTS,
        JOIN_FLOODS,
        GLINES_QUEUED,
        GLINES_SENT,
        SPAM_MATCHES,
        SPAM_FIRES,
        SPAM_ACTIONS,
    ]
    .into_iter()
    .map(|(n, h, l)| (n, ctx.metrics().counter(n, h, l).err()));
    let gauges = [ACTIVE, QUEUE_LENGTH]
        .into_iter()
        .map(|(n, h, l)| (n, ctx.metrics().gauge(n, h, l).err()));
    for (name, e) in counters.chain(gauges) {
        if let Some(e) = e {
            let text = format!("metric {name} not registered: {e}");
            crate::console::log_only(ctx, tracing::Level::WARN, &text);
        }
    }
}

/// A command ended with `outcome` (`ok` or `refused`).
pub(crate) fn command(ctx: &Ctx, name: &str, outcome: &str) {
    let (family, help, labels) = COMMANDS;
    if let Ok(c) = ctx.metrics().counter(family, help, labels) {
        c.inc(&[&name.to_ascii_lowercase(), outcome]);
    }
}

/// The nick scores were calibrated.
pub(crate) fn calibration(ctx: &Ctx) {
    let (family, help, labels) = CALIBRATIONS;
    if let Ok(c) = ctx.metrics().counter(family, help, labels) {
        c.inc(&[]);
    }
}

/// A drone channel was reported, checked by `trigger`.
pub(crate) fn report(ctx: &Ctx, trigger: &str) {
    let (family, help, labels) = REPORTS;
    if let Ok(c) = ctx.metrics().counter(family, help, labels) {
        c.inc(&[trigger]);
    }
}

/// The active list holds `n` channels.
pub(crate) fn active(ctx: &Ctx, n: usize) {
    let (family, help, labels) = ACTIVE;
    if let Ok(g) = ctx.metrics().gauge(family, help, labels) {
        g.set(&[], i64::try_from(n).unwrap_or(i64::MAX));
    }
}

/// Adds `n` to the counter `family`.
fn count(ctx: &Ctx, (family, help, labels): Family, n: usize) {
    if let Ok(c) = ctx.metrics().counter(family, help, labels) {
        c.with(&[]).inc_by(u64::try_from(n).unwrap_or(u64::MAX));
    }
}

/// A channel was found join flooded.
pub(crate) fn join_flood(ctx: &Ctx) {
    count(ctx, JOIN_FLOODS, 1);
}

/// `n` G-lines were queued.
pub(crate) fn glines_queued(ctx: &Ctx, n: usize) {
    count(ctx, GLINES_QUEUED, n);
}

/// A G-line was sent from the queue.
pub(crate) fn gline_sent(ctx: &Ctx) {
    count(ctx, GLINES_SENT, 1);
}

/// The G-line queue holds `n` G-lines.
pub(crate) fn queue_length(ctx: &Ctx, n: usize) {
    let (family, help, labels) = QUEUE_LENGTH;
    if let Ok(g) = ctx.metrics().gauge(family, help, labels) {
        g.set(&[], i64::try_from(n).unwrap_or(i64::MAX));
    }
}

/// A spam event of `event_type` (`TEXT` or `TEXT_REPEAT`) matched.
pub(crate) fn spam_match(ctx: &Ctx, event_type: &str) {
    let (family, help, labels) = SPAM_MATCHES;
    if let Ok(c) = ctx.metrics().counter(family, help, labels) {
        c.inc(&[&event_type.to_ascii_lowercase()]);
    }
}

/// A spam rule fired.
pub(crate) fn spam_rule_fire(ctx: &Ctx) {
    count(ctx, SPAM_FIRES, 1);
}

/// A spam `action` (`gline`, `kill`) ran with `outcome` (`done`, `skipped`, `failed`).
pub(crate) fn spam_action(ctx: &Ctx, action: &str, outcome: &str) {
    let (family, help, labels) = SPAM_ACTIONS;
    if let Ok(c) = ctx.metrics().counter(family, help, labels) {
        c.inc(&[action, outcome]);
    }
}
