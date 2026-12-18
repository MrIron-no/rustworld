//! The module's metrics, registered through [`Ctx::metrics`] and exported as `rustworld_module_dronescan_<name>` with
//! an `instance` label.
//!
//! | Name | Type | Labels | What |
//! |---|---|---|---|
//! | `commands_total` | counter | `command`, `outcome` | Commands from users, by name (lower case; `unknown` for an unknown word): `ok` ran, `refused` the user's level is too low |
//! | `calibrations_total` | counter | | Calibrations of the nick scores (at `Ready`, `Resync` and every `recalibrate_interval`) |
//! | `drone_reports_total` | counter | `trigger` | Drone channels reported, by what checked them: `calibration`, `recalibration`, `recheck` (SET, RESET), `join`, `nick` |
//! | `drone_channels_active` | gauge | | Channels on the active list |
//!
//! No family is labelled by channel or nick. Every helper registers its family again, which returns the one `init`
//! registered (see [`rustworld_core::metrics`]); a family that cannot be registered is skipped, never an error of the
//! module.

use rustworld_core::Ctx;

type Family = (&'static str, &'static str, &'static [&'static str]);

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
const ACTIVE: Family = ("drone_channels_active", "Channels on the active list", &[]);

/// Registers every family, so a scrape shows them from the start; logs one that cannot be registered.
pub(crate) fn register(ctx: &Ctx) {
    let counters = [COMMANDS, CALIBRATIONS, REPORTS]
        .into_iter()
        .map(|(n, h, l)| (n, ctx.metrics().counter(n, h, l).err()));
    let gauges = [ACTIVE]
        .into_iter()
        .map(|(n, h, l)| (n, ctx.metrics().gauge(n, h, l).err()));
    for (name, e) in counters.chain(gauges) {
        if let Some(e) = e {
            let text = format!("metric {name} not registered: {e}");
            ctx.log_event(tracing::Level::WARN, None, &text);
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
