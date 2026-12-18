//! Tracing events under a target chosen at runtime, and the reserved targets only they may use.
//!
//! `tracing` macros need their target at compile time, but some targets name a module instance: the module log
//! targets `module::<instance>` and the audit targets `audit::<instance>`. Log sinks and log subscriptions select
//! records by target, so these events need callsites of their own. [`emit`] builds one callsite per target, level and
//! field set on first use, registers it with `tracing` and keeps it for the life of the process (a few hundred bytes
//! for each combination ever used).
//!
//! # Reserved targets
//!
//! The targets `module` and `audit`, and every target below them (`module::…`, `audit::…`), are **reserved** for
//! events emitted through [`emit`]. The logger built by [`crate::build`] drops any other event under them, so a
//! `tracing::info!(target: "module::other", ..)` or `target: "audit::x"` written anywhere in the process reaches no
//! sink and no log subscription: code cannot pose as another module, or forge an audit record, in the logs.
//!
//! The core is the only caller of [`emit`]: it chooses the target from the module's own instance name. Modules are
//! compiled in, so this is defense in depth, not a sandbox: a module that depended on this crate directly could call
//! [`emit`] itself. Modules therefore depend on the core only, never on this crate.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, OnceLock, PoisonError, RwLock};

use tracing::callsite::{Callsite, DefaultCallsite, Identifier};
use tracing::field::{Field, FieldSet, Value};
use tracing::metadata::Kind;
use tracing::subscriber::Interest;
use tracing::{Event, Level, Metadata, Subscriber};
use tracing_subscriber::Layer;
use tracing_subscriber::layer::Context;

use crate::irc_sink::matches_prefix;

/// The reserved target prefixes (see the module docs).
pub(crate) const RESERVED_TARGETS: [&str; 2] = ["module", "audit"];

/// Whether `target` is reserved: one of [`RESERVED_TARGETS`] or below one.
pub(crate) fn is_reserved(target: &str) -> bool {
    RESERVED_TARGETS
        .iter()
        .any(|prefix| matches_prefix(target, prefix))
}

/// A runtime-built event callsite.
struct RuntimeCallsite {
    /// Set right after the callsite is allocated (the metadata names the callsite itself), before it is registered.
    meta: OnceLock<Metadata<'static>>,
}

impl Callsite for RuntimeCallsite {
    fn set_interest(&self, _: Interest) {
        // Not cached: `emit` asks the dispatcher on every event.
    }

    fn metadata(&self) -> &Metadata<'_> {
        self.meta.get().unwrap_or(&FALLBACK_META)
    }
}

/// Never used for an event: only what [`RuntimeCallsite::metadata`] returns before its metadata is set, which cannot
/// happen once it is registered.
static FALLBACK_CALLSITE: DefaultCallsite = DefaultCallsite::new(&FALLBACK_META);
static FALLBACK_META: Metadata<'static> = Metadata::new(
    "event",
    "rustworld::logevent",
    Level::INFO,
    None,
    None,
    None,
    FieldSet::new(&[], Identifier(&FALLBACK_CALLSITE)),
    Kind::EVENT,
);

/// The addresses of the metadata of every callsite [`emit`] built: the only events allowed under a reserved target.
static RUNTIME: RwLock<BTreeSet<usize>> = RwLock::new(BTreeSet::new());

/// Whether `meta` is the metadata of a callsite built by [`emit`].
fn is_runtime(meta: &Metadata<'_>) -> bool {
    let addr = std::ptr::from_ref(meta).addr();
    RUNTIME
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .contains(&addr)
}

/// The key of a callsite: target, level and field names.
type Key = (String, Level, &'static [&'static str]);

/// The metadata of the callsite for `target`, `level` and `fields`, created and registered on first use.
fn metadata(
    target: &str,
    level: Level,
    fields: &'static [&'static str],
) -> &'static Metadata<'static> {
    static CALLSITES: Mutex<BTreeMap<Key, &'static Metadata<'static>>> =
        Mutex::new(BTreeMap::new());
    let mut map = CALLSITES.lock().unwrap_or_else(PoisonError::into_inner);
    let key = (target.to_owned(), level, fields);
    if let Some(meta) = map.get(&key) {
        return meta;
    }
    let cs: &'static RuntimeCallsite = Box::leak(Box::new(RuntimeCallsite {
        meta: OnceLock::new(),
    }));
    let target: &'static str = Box::leak(target.to_owned().into_boxed_str());
    let meta = cs.meta.get_or_init(|| {
        Metadata::new(
            "event",
            target,
            level,
            None,
            None,
            None,
            FieldSet::new(fields, Identifier(cs)),
            Kind::EVENT,
        )
    });
    // Known before registration, which asks every dispatcher's filters about it.
    RUNTIME
        .write()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(std::ptr::from_ref(meta).addr());
    tracing::callsite::register(cs);
    map.insert(key, meta);
    meta
}

/// Emits an event at `level` under `target` with the fields `fields`, each set to the value at the same position of
/// `values` (`None` leaves the field out). Name the message field `message`, as the `tracing` macros do. The one way
/// to log under a reserved target (see the module docs).
pub fn emit<const N: usize>(
    target: &str,
    level: Level,
    fields: &'static [&'static str; N],
    values: [Option<&dyn Value>; N],
) {
    let meta = metadata(target, level, fields);
    tracing::dispatcher::get_default(|d| {
        if !d.enabled(meta) {
            return;
        }
        let set = meta.fields();
        let names: Vec<Field> = set.iter().collect();
        // The callsite is keyed by `fields`, so its field set always has `N` names.
        debug_assert_eq!(names.len(), N, "runtime callsite field count");
        if names.len() != N {
            return;
        }
        let pairs: [(&Field, Option<&dyn Value>); N] =
            std::array::from_fn(|i| (&names[i], values[i]));
        d.event(&Event::new(meta, &set.value_set(&pairs)));
    });
}

/// Emits `text` as the `message` of an event at `level` under `target` (see [`emit`]).
pub fn emit_message(target: &str, level: Level, text: &str) {
    let message = format_args!("{text}");
    emit(target, level, &["message"], [Some(&message)]);
}

/// A global layer that disables every event under a reserved target that [`emit`] did not build, for every sink and
/// log subscription alike.
pub(crate) struct ReservedTargets;

impl ReservedTargets {
    fn allows(meta: &Metadata<'_>) -> bool {
        !meta.is_event() || !is_reserved(meta.target()) || is_runtime(meta)
    }
}

impl<S: Subscriber> Layer<S> for ReservedTargets {
    fn register_callsite(&self, meta: &'static Metadata<'static>) -> Interest {
        if Self::allows(meta) {
            Interest::always()
        } else {
            Interest::never()
        }
    }

    fn enabled(&self, meta: &Metadata<'_>, _ctx: Context<'_, S>) -> bool {
        Self::allows(meta)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reserved_targets_respect_path_boundaries() {
        for t in [
            "module",
            "module::a",
            "module::a::sql",
            "audit",
            "audit::ops",
        ] {
            assert!(is_reserved(t), "{t}");
        }
        for t in [
            "modules",
            "auditor::x",
            "rustworld::core",
            "rustworld_mod_x::module",
        ] {
            assert!(!is_reserved(t), "{t}");
        }
    }
}
