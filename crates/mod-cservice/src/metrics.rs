//! The module's metrics, registered through [`Ctx::metrics`] and exported as `rustworld_module_cservice_<name>` with
//! an `instance` label.
//!
//! | Name | Type | Labels | What |
//! |---|---|---|---|
//! | `channels_joined` | gauge | | The channels X joined (GNUWorld's `joinCount`; `STATUS *` counts X's channels on the network instead, S7) |
//!
//! A family that cannot be registered is skipped, never an error of the module.

use rustworld_core::Ctx;

/// The gauge of the join count: name, help.
const CHANNELS_JOINED: (&str, &str) = ("channels_joined", "The channels X joined (joinCount)");

/// Sets the `channels_joined` gauge to `n`.
pub fn channels_joined(ctx: &Ctx, n: i64) {
    if let Ok(g) = ctx
        .metrics()
        .gauge(CHANNELS_JOINED.0, CHANNELS_JOINED.1, &[])
    {
        g.set(&[], n);
    }
}
