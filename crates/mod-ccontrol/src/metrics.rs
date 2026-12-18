//! The module's metrics, registered through [`Ctx::metrics`] and exported as `rustworld_module_ccontrol_<name>` with
//! an `instance` label.
//!
//! | Name | Type | Labels | What |
//! |---|---|---|---|
//! | `commands_total` | counter | `command`, `outcome` | Commands by canonical name (lower case; `unknown` for an unknown one): `ok` ran, `refused` stopped by the access checks or too few arguments, `error` no handler |
//! | `glines_set_total` | counter | `kind` | G-lines stored after the network's answer: `gline` (GLINE, FORCEGLINE, the API), `sgline` (SGLINE), `gchan` (GCHAN, CHANGLINE, SCHANGLINE, a channel mask through the API), `auto` (connection limits) |
//! | `glines_removed_total` | counter | `kind` | G-lines removed after the network confirmed: `gline` (REMGLINE, the API), `sgline` (REMSGLINE), `gchan` (REMGCHAN) |
//! | `glines_active` | gauge | `kind` | Active G-lines on the network by mask form: `gline` (user@host), `sgline` (realname), `gchan` (channel); set on every G-line event, `Ready` and `Resync` |
//! | `registration_checks_total` | counter | `answer` | Registration checks answered `allow` or `deny` (a connection-limit refusal) |
//! | `excess_reports_total` | counter | | Connection-limit excesses reported after connect |
//! | `opers` | gauge | `level` | Opers by level (`uhs`, `oper`, `admin`, `smt`, `coder`) |
//! | `flood_ignores_total` | counter | | Ignores set for flooding |
//! | `ignored_messages_total` | counter | | Messages dropped because their sender is ignored |
//! | `audit_records_total` | counter | | Audit records written (commands, automatic G-lines, API writes) |
//!
//! Every helper here registers its family again, which returns the one `init` registered (see
//! [`rustworld_core::metrics`]); a family that cannot be registered is skipped, never an error of the module.

use rustworld_core::Ctx;
use rustworld_core::metrics::{CounterVec, GaugeVec};

use crate::access::Level;
use crate::gline::{RemoveOutcome, SetOutcome};
use crate::gline_ops::OpResult;
use crate::store::Store;

const COMMANDS: (&str, &str, &[&str]) = (
    "commands",
    "Commands by canonical name and outcome (ok, refused, error)",
    &["command", "outcome"],
);
const GLINES_SET: (&str, &str, &[&str]) = (
    "glines_set",
    "G-lines stored after the network's answer, by kind (gline, sgline, gchan, auto)",
    &["kind"],
);
const GLINES_REMOVED: (&str, &str, &[&str]) = (
    "glines_removed",
    "G-lines removed after the network confirmed, by kind (gline, sgline, gchan)",
    &["kind"],
);
const GLINES_ACTIVE: (&str, &str, &[&str]) = (
    "glines_active",
    "Active G-lines on the network by mask form (gline: user@host, sgline: realname, gchan: channel)",
    &["kind"],
);
const CHECKS: (&str, &str, &[&str]) = (
    "registration_checks",
    "Registration checks answered, by answer (allow, deny)",
    &["answer"],
);
const EXCESS: (&str, &str, &[&str]) = (
    "excess_reports",
    "Connection-limit excesses reported after connect",
    &[],
);
const OPERS: (&str, &str, &[&str]) = ("opers", "Opers by level", &["level"]);
const FLOOD_IGNORES: (&str, &str, &[&str]) = ("flood_ignores", "Ignores set for flooding", &[]);
const IGNORED: (&str, &str, &[&str]) = (
    "ignored_messages",
    "Messages dropped because their sender is ignored",
    &[],
);
const AUDIT: (&str, &str, &[&str]) = ("audit_records", "Audit records written", &[]);

const COUNTERS: [(&str, &str, &[&str]); 8] = [
    COMMANDS,
    GLINES_SET,
    GLINES_REMOVED,
    CHECKS,
    EXCESS,
    FLOOD_IGNORES,
    IGNORED,
    AUDIT,
];
const GAUGES: [(&str, &str, &[&str]); 2] = [GLINES_ACTIVE, OPERS];

fn counter(ctx: &Ctx, (name, help, labels): (&str, &str, &[&str])) -> Option<CounterVec> {
    ctx.metrics().counter(name, help, labels).ok()
}

fn gauge(ctx: &Ctx, (name, help, labels): (&str, &str, &[&str])) -> Option<GaugeVec> {
    ctx.metrics().gauge(name, help, labels).ok()
}

/// Registers every family, so a scrape shows them from the start; logs the first that cannot be registered.
pub(crate) fn register(ctx: &Ctx) {
    let counters = COUNTERS
        .iter()
        .map(|&(n, h, l)| (n, ctx.metrics().counter(n, h, l).err()));
    let gauges = GAUGES
        .iter()
        .map(|&(n, h, l)| (n, ctx.metrics().gauge(n, h, l).err()));
    if let Some((name, Some(e))) = counters.chain(gauges).find(|(_, e)| e.is_some()) {
        ctx.log_event(
            tracing::Level::WARN,
            None,
            &format!("metric {name} not registered: {e}"),
        );
    }
}

/// A command ended with `outcome` (`ok`, `refused` or `error`).
pub(crate) fn command(ctx: &Ctx, name: &str, outcome: &str) {
    if let Some(c) = counter(ctx, COMMANDS) {
        c.inc(&[&name.to_ascii_lowercase(), outcome]);
    }
}

/// The kind a G-line command sets or removes, by its canonical name; `None` for any other command.
pub(crate) fn gline_kind(command: &str) -> Option<&'static str> {
    match command {
        "GLINE" | "FORCEGLINE" | "REMGLINE" => Some("gline"),
        "SGLINE" | "REMSGLINE" => Some("sgline"),
        "GCHAN" | "REMGCHAN" | "CHANGLINE" | "SCHANGLINE" => Some("gchan"),
        _ => None,
    }
}

/// `n` G-lines of `kind` were stored.
pub(crate) fn glines_set(ctx: &Ctx, kind: &str, n: usize) {
    if n > 0
        && let Some(c) = counter(ctx, GLINES_SET)
    {
        c.with(&[kind]).inc_by(u64::try_from(n).unwrap_or(u64::MAX));
    }
}

/// `n` G-lines of `kind` were removed.
pub(crate) fn glines_removed(ctx: &Ctx, kind: &str, n: usize) {
    if n > 0
        && let Some(c) = counter(ctx, GLINES_REMOVED)
    {
        c.with(&[kind]).inc_by(u64::try_from(n).unwrap_or(u64::MAX));
    }
}

/// Counts the G-lines `results` stored and removed: under `kind`, or for `None` (the API) `gchan` for a channel mask
/// and `gline` otherwise.
pub(crate) fn op_results(ctx: &Ctx, kind: Option<&str>, results: &[OpResult]) {
    for r in results {
        match r {
            OpResult::Set(SetOutcome::Set { row, .. }) => {
                let k = kind.unwrap_or(if row.mask.starts_with('#') {
                    "gchan"
                } else {
                    "gline"
                });
                glines_set(ctx, k, 1);
            }
            OpResult::Remove(RemoveOutcome::Removed) => {
                glines_removed(ctx, kind.unwrap_or("gline"), 1)
            }
            _ => {}
        }
    }
}

/// Counts the active G-lines of the latest network state by mask form.
pub(crate) fn glines_active(ctx: &Ctx) {
    let Some(g) = gauge(ctx, GLINES_ACTIVE) else {
        return;
    };
    let (mut user, mut realname, mut channel) = (0, 0, 0);
    for gl in ctx.net().glines().into_iter().filter(|g| g.active) {
        if gl.mask.starts_with('#') {
            channel += 1;
        } else if gl.mask.starts_with("$R") {
            realname += 1;
        } else {
            user += 1;
        }
    }
    for (kind, n) in [("gline", user), ("sgline", realname), ("gchan", channel)] {
        g.set(&[kind], n);
    }
}

/// A registration check was answered; `denied` for a connection-limit refusal.
pub(crate) fn registration_check(ctx: &Ctx, denied: bool) {
    if let Some(c) = counter(ctx, CHECKS) {
        c.inc(&[if denied { "deny" } else { "allow" }]);
    }
}

/// `n` excesses were reported after connect.
pub(crate) fn excess_reports(ctx: &Ctx, n: usize) {
    if n > 0
        && let Some(c) = counter(ctx, EXCESS)
    {
        c.with(&[]).inc_by(u64::try_from(n).unwrap_or(u64::MAX));
    }
}

/// Sets the opers gauge from `store`'s cached oper table.
pub(crate) fn opers(ctx: &Ctx, store: &Store) {
    let Some(g) = gauge(ctx, OPERS) else {
        return;
    };
    for level in Level::ALL {
        let n = store
            .opers()
            .filter(|o| Level::from_i16(o.level) == Some(level))
            .count();
        g.set(
            &[&level.name().to_ascii_lowercase()],
            i64::try_from(n).unwrap_or(i64::MAX),
        );
    }
}

/// A sender was ignored for flooding.
pub(crate) fn flood_ignore(ctx: &Ctx) {
    if let Some(c) = counter(ctx, FLOOD_IGNORES) {
        c.inc(&[]);
    }
}

/// A message was dropped because its sender is ignored.
pub(crate) fn ignored_message(ctx: &Ctx) {
    if let Some(c) = counter(ctx, IGNORED) {
        c.inc(&[]);
    }
}

/// An audit record was written.
pub(crate) fn audit_record(ctx: &Ctx) {
    if let Some(c) = counter(ctx, AUDIT) {
        c.inc(&[]);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    #[test]
    fn every_family_registers_and_the_helpers_reuse_it() {
        let (ctx, _rx) = Ctx::new_for_test("cc", BTreeSet::new(), None);
        register(&ctx);
        command(&ctx, "GLINE", "ok");
        command(&ctx, "GLINE", "ok");
        command(&ctx, "unknown", "refused");
        glines_set(&ctx, "auto", 3);
        glines_removed(&ctx, "gchan", 0);
        registration_check(&ctx, true);
        excess_reports(&ctx, 2);
        flood_ignore(&ctx);
        ignored_message(&ctx);
        audit_record(&ctx);
        glines_active(&ctx);
        let m = ctx.metrics();
        let c = |(n, h, l): (&str, &str, &[&str])| m.counter(n, h, l).unwrap();
        assert_eq!(c(COMMANDS).with(&["gline", "ok"]).get(), 2);
        assert_eq!(c(COMMANDS).with(&["unknown", "refused"]).get(), 1);
        assert_eq!(c(GLINES_SET).with(&["auto"]).get(), 3);
        assert_eq!(c(GLINES_REMOVED).with(&["gchan"]).get(), 0);
        assert_eq!(c(CHECKS).with(&["deny"]).get(), 1);
        assert_eq!(c(EXCESS).with(&[]).get(), 2);
        assert_eq!(c(FLOOD_IGNORES).with(&[]).get(), 1);
        assert_eq!(c(IGNORED).with(&[]).get(), 1);
        assert_eq!(c(AUDIT).with(&[]).get(), 1);
        let (n, h, l) = GLINES_ACTIVE;
        assert_eq!(m.gauge(n, h, l).unwrap().with(&["gline"]).get(), 0);
    }

    #[test]
    fn gline_commands_map_to_their_kind() {
        assert_eq!(gline_kind("FORCEGLINE"), Some("gline"));
        assert_eq!(gline_kind("REMSGLINE"), Some("sgline"));
        assert_eq!(gline_kind("SCHANGLINE"), Some("gchan"));
        assert_eq!(gline_kind("JUPE"), None);
    }
}
