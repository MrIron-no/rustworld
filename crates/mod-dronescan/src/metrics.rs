//! The module's metrics, registered through [`Ctx::metrics`] and exported as `rustworld_module_dronescan_<name>` with
//! an `instance` label.
//!
//! | Name | Type | Labels | What |
//! |---|---|---|---|
//! | `commands_total` | counter | `command`, `outcome` | Commands from users, by name (lower case; `unknown` for an unknown word): `ok` ran, `refused` the user's level is too low |
//!
//! Every helper registers its family again, which returns the one `init` registered (see
//! [`rustworld_core::metrics`]); a family that cannot be registered is skipped, never an error of the module.

use rustworld_core::Ctx;

const COMMANDS: (&str, &str, &[&str]) = (
    "commands",
    "Commands from users by name and outcome (ok, refused)",
    &["command", "outcome"],
);

/// Registers every family, so a scrape shows them from the start; logs one that cannot be registered.
pub(crate) fn register(ctx: &Ctx) {
    let (name, help, labels) = COMMANDS;
    if let Err(e) = ctx.metrics().counter(name, help, labels) {
        let text = format!("metric {name} not registered: {e}");
        ctx.log_event(tracing::Level::WARN, None, &text);
    }
}

/// A command ended with `outcome` (`ok` or `refused`).
pub(crate) fn command(ctx: &Ctx, name: &str, outcome: &str) {
    let (family, help, labels) = COMMANDS;
    if let Ok(c) = ctx.metrics().counter(family, help, labels) {
        c.inc(&[&name.to_ascii_lowercase(), outcome]);
    }
}
