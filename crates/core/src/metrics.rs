//! Metrics a module registers through [`Ctx::metrics`](crate::Ctx::metrics), and the process's [`Metrics`].
//!
//! A module registers its families in `init` (see [`ModuleMetrics`]); they are exported as
//! `rustworld_module_<kind>_<name>` with an `instance` label. Label values must come from a small set the module knows
//! in advance: never a nick, account, address, mask or channel.

pub use rustworld_metrics::module::{Counter, Gauge, Histogram};
pub use rustworld_metrics::{
    CounterVec, GaugeVec, HistogramVec, MAX_BUCKETS, MAX_FAMILIES, MAX_LABELS, MAX_SERIES, Metrics,
    MetricsError, ModuleMetrics, NetworkSize,
};
