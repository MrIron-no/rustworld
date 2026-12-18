//! RustWorld metrics: one Prometheus registry per process, encoded as OpenMetrics text.
//!
//! [`Metrics`] is built once at startup and passed explicitly to whoever records (the core actor, the module host,
//! the API, the database pools, the hot upgrade); there is no global registry. Cloning it is cheap (one `Arc`).
//!
//! Three kinds of families live in it:
//!
//! - **Counters and histograms recorded where things happen** ([`CoreMetrics`], [`HostMetrics`], [`UpgradeMetrics`],
//!   [`ApiMetrics`], [`DbMetrics`]): atomics, cheap enough for the hot paths.
//! - **Values read at scrape time** ([`ScrapeView`], [`NetworkSize`]): module status, database pools, the audit queue,
//!   logging drops and the network size are not tracked on every event; the scrape handler collects them and
//!   [`Metrics::render`] encodes them.
//! - **Module families** ([`module`]): counters, gauges and histograms a module registers through its `Ctx`, under
//!   `rustworld_module_<kind>_<name>` with an `instance` label. Each load of a module gets a fresh set, replaced on
//!   reload and removed on unload, so nothing piles up.
//!
//! Every counter, gauge and histogram restarts from zero in a new process, including one started by a hot upgrade:
//! Prometheus treats that as a counter reset, and `rustworld_process_start_time_seconds` marks it.
//!
//! Labels never carry a nick, account, address, mask or channel: only names from the config or the code (instance,
//! kind, pool, route template) and small fixed sets (outcome, state, status class).

#![warn(missing_docs)]

use std::fmt::Write as _;
use std::sync::{Arc, Mutex, PoisonError};

use prometheus_client::encoding::EncodeLabelSet;
use prometheus_client::metrics::gauge::{ConstGauge, Gauge};
use prometheus_client::metrics::info::Info;
use prometheus_client::registry::Registry;

mod families;
pub mod module;
mod view;

pub use families::{
    ApiMetrics, CoreMetrics, DbMetrics, FREEZE_BUCKETS, FailureReason, HostMetrics,
    LATENCY_BUCKETS, UpgradeMetrics,
};
pub use module::{
    CounterVec, GaugeVec, HistogramVec, MAX_BUCKETS, MAX_FAMILIES, MAX_LABELS, MAX_SERIES,
    MetricsError, ModuleHub, ModuleMetrics,
};
pub use view::{AuditView, LogView, ModuleView, NetworkSize, PoolView, ScrapeView};

/// The `Content-Type` of [`Metrics::render`]'s output.
pub const CONTENT_TYPE: &str = "application/openmetrics-text; version=1.0.0; charset=utf-8";

/// What `rustworld_build_info` and `rustworld_process_start_time_seconds` report.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BuildInfo {
    /// The RustWorld version.
    pub version: String,
    /// The ircu3 commit the binary is built against (short form).
    pub ircu3_rev: String,
    /// When the process started, in seconds since the Unix epoch.
    pub start_unix_secs: f64,
}

#[derive(Debug, Clone, Hash, PartialEq, Eq, EncodeLabelSet)]
struct BuildLabels {
    version: String,
    ircu3_rev: String,
}

struct Inner {
    registry: Registry,
    core: CoreMetrics,
    host: HostMetrics,
    upgrade: UpgradeMetrics,
    api: ApiMetrics,
    db: DbMetrics,
    modules: ModuleHub,
    network: Mutex<Option<view::NetworkSource>>,
}

/// The process's metrics: the registry and the handles to record into. Cheap to clone.
#[derive(Clone)]
pub struct Metrics {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for Metrics {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Metrics").finish_non_exhaustive()
    }
}

impl Default for Metrics {
    /// Metrics with an empty [`BuildInfo`]: for tests and for code that runs without a metrics listener.
    fn default() -> Metrics {
        Metrics::new(BuildInfo::default())
    }
}

impl Metrics {
    /// Builds the registry with every core family registered.
    pub fn new(build: BuildInfo) -> Metrics {
        let mut registry = Registry::default();
        registry.register(
            "rustworld_build",
            "RustWorld build: version and the ircu3 commit it is built against (always 1)",
            Info::new(BuildLabels {
                version: build.version,
                ircu3_rev: build.ircu3_rev,
            }),
        );
        let start: Gauge<f64, std::sync::atomic::AtomicU64> = Gauge::default();
        start.set(build.start_unix_secs);
        registry.register(
            "rustworld_process_start_time_seconds",
            "When this process started, in seconds since the Unix epoch (a hot upgrade starts a new process)",
            start,
        );
        let core = CoreMetrics::register(&mut registry);
        let host = HostMetrics::register(&mut registry);
        let upgrade = UpgradeMetrics::register(&mut registry);
        let api = ApiMetrics::register(&mut registry);
        let db = DbMetrics::register(&mut registry);
        let modules = ModuleHub::default();
        registry.register_collector(Box::new(modules.collector()));
        Metrics {
            inner: Arc::new(Inner {
                registry,
                core,
                host,
                upgrade,
                api,
                db,
                modules,
                network: Mutex::new(None),
            }),
        }
    }

    /// The core actor's families.
    pub fn core(&self) -> &CoreMetrics {
        &self.inner.core
    }

    /// The module host's families.
    pub fn host(&self) -> &HostMetrics {
        &self.inner.host
    }

    /// The hot upgrade's families.
    pub fn upgrade(&self) -> &UpgradeMetrics {
        &self.inner.upgrade
    }

    /// The HTTP API's families.
    pub fn api(&self) -> &ApiMetrics {
        &self.inner.api
    }

    /// The database pools' families.
    pub fn db(&self) -> &DbMetrics {
        &self.inner.db
    }

    /// The module families registry (see [`module`]).
    pub fn modules(&self) -> &ModuleHub {
        &self.inner.modules
    }

    /// Installs the function that reads the network size at scrape time (the core's latest live state). The last
    /// one installed wins.
    pub fn set_network_source(&self, source: impl Fn() -> NetworkSize + Send + Sync + 'static) {
        *self
            .inner
            .network
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(source));
    }

    /// Encodes every family as OpenMetrics text, with `view` as the scrape-time values. Ends with `# EOF`.
    ///
    /// Each call encodes its own `view` (in a registry of its own, next to the shared one), so concurrent renders never
    /// mix their values.
    pub fn render(&self, view: ScrapeView) -> String {
        use prometheus_client::encoding::text::{encode_eof, encode_registry};
        let network = self
            .inner
            .network
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let mut scraped = Registry::default();
        scraped.register_collector(Box::new(view::ViewCollector::new(view, network)));
        let mut out = String::new();
        let encoded = encode_registry(&mut out, &self.inner.registry)
            .and_then(|()| encode_registry(&mut out, &scraped))
            .and_then(|()| encode_eof(&mut out));
        if encoded.is_err() {
            // Writing to a String cannot fail; a collector's error leaves a partial text, so end it properly.
            out.clear();
            let _ = writeln!(out, "# EOF");
        }
        out
    }
}

/// A gauge sample for the scrape-time collectors.
pub(crate) fn const_gauge(v: f64) -> ConstGauge<f64> {
    ConstGauge::new(v)
}

#[cfg(test)]
mod tests;
