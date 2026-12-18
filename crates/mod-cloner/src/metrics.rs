//! The module's metrics, registered through [`Ctx::metrics`] and exported as `rustworld_module_cloner_<name>` with an
//! `instance` label.
//!
//! | Name | Type | Labels | What |
//! |---|---|---|---|
//! | `clones` | gauge | | Landed clones |
//! | `spawned_total` | counter | | Clones this instance asked for that landed (not those the core announces again after a hot upgrade) |
//! | `quit_total` | counter | | Clones gone (quit by a command or a CYCLE, killed, or lost in a split), whichever instance introduced them |
//! | `cycled_total` | counter | | Clones a CYCLE quit to introduce again |
//! | `join_skipped_total` | counter | `reason` | Clone joins skipped for the channel's join rules, by `JoinRefusal` variant (`AlreadyMember`, `InviteOnly`, `Key`, `Full`, `RegisteredOnly`, `TlsOnly`, `Banned`) |
//!
//! Every helper registers its family again, which returns the one [`register`] registered (see
//! [`rustworld_core::metrics`]); a family that cannot be registered is skipped, never an error of the module.

use rustworld_core::Ctx;
use rustworld_core::metrics::{CounterVec, GaugeVec};
use rustworld_util::join::JoinRefusal;

/// A family: name, help, labels.
type Family = (&'static str, &'static str, &'static [&'static str]);

const CLONES: Family = ("clones", "Landed clones", &[]);
const SPAWNED: Family = ("spawned", "Clones that landed", &[]);
const QUIT: Family = (
    "quit",
    "Clones gone (quit by a command or a cycle, killed, or lost in a split)",
    &[],
);
const CYCLED: Family = ("cycled", "Clones a cycle quit to introduce again", &[]);
const JOIN_SKIPPED: Family = (
    "join_skipped",
    "Clone joins skipped for the channel's join rules, by reason",
    &["reason"],
);

const COUNTERS: [Family; 4] = [SPAWNED, QUIT, CYCLED, JOIN_SKIPPED];

fn counter(ctx: &Ctx, (name, help, labels): Family) -> Option<CounterVec> {
    ctx.metrics().counter(name, help, labels).ok()
}

fn gauge(ctx: &Ctx, (name, help, labels): Family) -> Option<GaugeVec> {
    ctx.metrics().gauge(name, help, labels).ok()
}

/// Registers every family, so a scrape shows them from the start; logs the first that cannot be registered.
pub fn register(ctx: &Ctx) {
    let gauges = std::iter::once((
        CLONES.0,
        ctx.metrics().gauge(CLONES.0, CLONES.1, CLONES.2).err(),
    ));
    let counters = COUNTERS
        .iter()
        .map(|&(n, h, l)| (n, ctx.metrics().counter(n, h, l).err()));
    if let Some((name, Some(e))) = gauges.chain(counters).find(|(_, e)| e.is_some()) {
        tracing::warn!(instance = %ctx.instance(), "metric {name} not registered: {e}");
    }
}

/// Sets the clones gauge to `n` landed clones.
pub fn clones(ctx: &Ctx, n: usize) {
    if let Some(g) = gauge(ctx, CLONES) {
        g.set(&[], i64::try_from(n).unwrap_or(i64::MAX));
    }
}

fn add(ctx: &Ctx, family: Family, n: usize) {
    if n > 0
        && let Some(c) = counter(ctx, family)
    {
        c.with(&[]).inc_by(u64::try_from(n).unwrap_or(u64::MAX));
    }
}

/// A clone this instance asked for landed.
pub fn spawned(ctx: &Ctx) {
    add(ctx, SPAWNED, 1);
}

/// A clone is gone.
pub fn quit(ctx: &Ctx) {
    add(ctx, QUIT, 1);
}

/// A CYCLE quit `n` clones to introduce them again.
pub fn cycled(ctx: &Ctx, n: usize) {
    add(ctx, CYCLED, n);
}

/// The `reason` label of a join refusal: its variant name.
pub fn refusal_name(refusal: &JoinRefusal) -> &'static str {
    match refusal {
        JoinRefusal::AlreadyMember => "AlreadyMember",
        JoinRefusal::InviteOnly => "InviteOnly",
        JoinRefusal::Key => "Key",
        JoinRefusal::Full => "Full",
        JoinRefusal::RegisteredOnly => "RegisteredOnly",
        JoinRefusal::TlsOnly => "TlsOnly",
        JoinRefusal::Banned => "Banned",
    }
}

/// A clone's join was skipped for `refusal`.
pub fn join_skipped(ctx: &Ctx, refusal: &JoinRefusal) {
    if let Some(c) = counter(ctx, JOIN_SKIPPED) {
        c.inc(&[refusal_name(refusal)]);
    }
}

/// The value of counter `name` (`spawned`, `quit`, `cycled` or `join_skipped`) for `labels`; 0 when not registered.
#[cfg(test)]
pub(crate) fn count(ctx: &Ctx, name: &str, labels: &[&str]) -> u64 {
    COUNTERS
        .into_iter()
        .find(|f| f.0 == name)
        .and_then(|f| counter(ctx, f))
        .map_or(0, |c| c.with(labels).get())
}

/// The value of the clones gauge; 0 when not registered.
#[cfg(test)]
pub(crate) fn clones_value(ctx: &Ctx) -> i64 {
    gauge(ctx, CLONES).map_or(0, |g| g.with(&[]).get())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use rustworld_core::CtxParts;

    use super::*;

    fn ctx() -> Ctx {
        Ctx::new(CtxParts::for_test("cloner").0)
    }

    #[test]
    fn helpers_count_and_set() {
        let ctx = ctx();
        register(&ctx);
        clones(&ctx, 7);
        assert_eq!(clones_value(&ctx), 7);
        spawned(&ctx);
        spawned(&ctx);
        quit(&ctx);
        cycled(&ctx, 3);
        cycled(&ctx, 0);
        join_skipped(&ctx, &JoinRefusal::Banned);
        join_skipped(&ctx, &JoinRefusal::InviteOnly);
        join_skipped(&ctx, &JoinRefusal::Banned);
        assert_eq!(count(&ctx, "spawned", &[]), 2);
        assert_eq!(count(&ctx, "quit", &[]), 1);
        assert_eq!(count(&ctx, "cycled", &[]), 3);
        assert_eq!(count(&ctx, "join_skipped", &["Banned"]), 2);
        assert_eq!(count(&ctx, "join_skipped", &["InviteOnly"]), 1);
        assert_eq!(count(&ctx, "join_skipped", &["Key"]), 0);
    }

    #[test]
    fn refusal_names_are_the_variant_names() {
        for r in [
            JoinRefusal::AlreadyMember,
            JoinRefusal::InviteOnly,
            JoinRefusal::Key,
            JoinRefusal::Full,
            JoinRefusal::RegisteredOnly,
            JoinRefusal::TlsOnly,
            JoinRefusal::Banned,
        ] {
            assert_eq!(refusal_name(&r), format!("{r:?}"));
        }
    }

    #[test]
    fn families_are_named_for_the_module() {
        let ctx = ctx();
        assert_eq!(
            ctx.metrics().full_name("clones"),
            "rustworld_module_test_clones"
        );
    }
}
