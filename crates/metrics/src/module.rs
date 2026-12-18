//! Module families: counters, gauges and histograms a module registers through its `Ctx`.
//!
//! A module registers a family by a short name, a help text and the names of its labels; the core puts it under
//! `rustworld_module_<kind>_<name>` (a counter gets `_total` on top) and adds an `instance` label to every sample. The
//! label names are fixed at registration; the values are the module's, and must come from a small set it knows in
//! advance (a command name, an outcome), never from users (nicks, accounts, addresses, masks, channels).
//!
//! # Bounds
//!
//! - at most [`MAX_FAMILIES`] families per instance, [`MAX_LABELS`] labels per family and [`MAX_BUCKETS`] buckets
//!   per histogram; a registration past them is an error;
//! - at most [`MAX_SERIES`] label value sets per family: past it, and for a value set of the wrong length, the vector
//!   hands out a metric that is not exported and counts it in
//!   `rustworld_module_metric_series_overflow_total{instance,kind}`.
//!
//! # Life cycle
//!
//! Each load of an instance gets a fresh [`ModuleMetrics`] from [`ModuleHub::attach`], which replaces whatever the
//! instance had: a reload starts its families from zero and never duplicates them. [`ModuleHub::detach`] (unload)
//! removes them. A handle kept from an earlier load still works but records into families no scrape sees any more.
//!
//! Registering the same name again with the same type, help, labels and buckets returns the same family (so `init`
//! may simply register again); with a different shape it is [`MetricsError::Conflict`], also when another instance of
//! the same kind registered the name differently.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use prometheus_client::collector::Collector;
use prometheus_client::encoding::{DescriptorEncoder, EncodeMetric};
use prometheus_client::metrics::MetricType;

pub use prometheus_client::metrics::counter::Counter;
pub use prometheus_client::metrics::gauge::Gauge;
pub use prometheus_client::metrics::histogram::Histogram;

/// The most families one instance may register.
pub const MAX_FAMILIES: usize = 32;
/// The most labels a family may have (besides the `instance` label the core adds).
pub const MAX_LABELS: usize = 4;
/// The most label value sets a family keeps; more are counted as overflow and not exported.
pub const MAX_SERIES: usize = 256;
/// The most buckets a histogram may have.
pub const MAX_BUCKETS: usize = 32;
/// The longest family or label name.
const MAX_NAME: usize = 48;

/// Names the core's own families use under `rustworld_module_`; a module family may not take one.
const RESERVED: [&str; 12] = [
    "rustworld_module_state",
    "rustworld_module_inbox_depth",
    "rustworld_module_inbox_capacity",
    "rustworld_module_events_dropped",
    "rustworld_module_resyncs",
    "rustworld_module_events_skipped",
    "rustworld_module_log_records_dropped",
    "rustworld_module_checks_failed_open",
    "rustworld_module_loads",
    "rustworld_module_reloads",
    "rustworld_module_failures",
    "rustworld_module_metric_series_overflow",
];

/// Suffixes OpenMetrics gives a meaning; a family name may not end with one.
const RESERVED_SUFFIXES: [&str; 7] = [
    "_total", "_count", "_sum", "_bucket", "_created", "_info", "_gcount",
];

/// Why a module family could not be registered.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MetricsError {
    /// The family name is not `[a-z][a-z0-9_]*` of at most 48 bytes, or ends with a reserved suffix.
    #[error("metrics: invalid family name {0:?}")]
    InvalidName(String),
    /// A label name is not `[a-z][a-z0-9_]*` of at most 48 bytes, is `instance`, `le` or `quantile`, or repeats.
    #[error("metrics: invalid label name {0:?}")]
    InvalidLabel(String),
    /// More than [`MAX_LABELS`] labels.
    #[error("metrics: more than {MAX_LABELS} labels")]
    TooManyLabels,
    /// More than [`MAX_FAMILIES`] families in this instance.
    #[error("metrics: more than {MAX_FAMILIES} families")]
    TooManyFamilies,
    /// Histogram buckets that are empty, more than [`MAX_BUCKETS`], not finite or not increasing.
    #[error("metrics: invalid buckets for {0:?}")]
    InvalidBuckets(String),
    /// The name is taken by a family of another shape (type, help, labels or buckets), by this instance, another
    /// instance of the same kind or the core.
    #[error("metrics: {0:?} is already registered differently")]
    Conflict(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Type {
    Counter,
    Gauge,
    Histogram,
}

#[derive(Debug, Clone, PartialEq)]
struct Shape {
    ty: Type,
    help: String,
    labels: Vec<String>,
    buckets: Vec<f64>,
}

#[derive(Debug, Clone)]
enum Series {
    Counter(Counter),
    Gauge(Gauge),
    Histogram(Histogram),
}

impl Series {
    fn new(shape: &Shape) -> Series {
        match shape.ty {
            Type::Counter => Series::Counter(Counter::default()),
            Type::Gauge => Series::Gauge(Gauge::default()),
            Type::Histogram => Series::Histogram(Histogram::new(shape.buckets.iter().copied())),
        }
    }

    fn encode(&self, encoder: prometheus_client::encoding::MetricEncoder) -> std::fmt::Result {
        match self {
            Series::Counter(c) => c.encode(encoder),
            Series::Gauge(g) => g.encode(encoder),
            Series::Histogram(h) => h.encode(encoder),
        }
    }
}

#[derive(Debug)]
struct FamilyData {
    shape: Shape,
    series: Mutex<BTreeMap<Vec<String>, Series>>,
    /// The instance's overflow counter.
    overflow: Counter,
}

impl FamilyData {
    /// The series of `values`; a detached one (counted as overflow) for the wrong number of values or past
    /// [`MAX_SERIES`].
    fn series(&self, values: &[&str]) -> Series {
        if values.len() != self.shape.labels.len() {
            self.overflow.inc();
            return Series::new(&self.shape);
        }
        let mut map = lock(&self.series);
        let key: Vec<String> = values.iter().map(|v| (*v).to_owned()).collect();
        if let Some(s) = map.get(&key) {
            return s.clone();
        }
        let s = Series::new(&self.shape);
        if map.len() >= MAX_SERIES {
            self.overflow.inc();
            return s;
        }
        map.insert(key, s.clone());
        s
    }
}

#[derive(Debug)]
struct Entry {
    instance: String,
    kind: String,
    /// `rustworld_module_<kind>_`.
    prefix: String,
    families: Mutex<BTreeMap<String, Arc<FamilyData>>>,
    overflow: Counter,
}

#[derive(Debug, Default)]
struct HubInner {
    entries: Mutex<BTreeMap<String, Arc<Entry>>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Every instance's module families. Cheap to clone.
#[derive(Debug, Clone, Default)]
pub struct ModuleHub {
    inner: Arc<HubInner>,
}

impl ModuleHub {
    /// A fresh set of families for a new load of `instance` of `kind`, replacing whatever the instance had.
    pub fn attach(&self, instance: &str, kind: &str) -> ModuleMetrics {
        let entry = new_entry(instance, kind);
        lock(&self.inner.entries).insert(instance.to_owned(), Arc::clone(&entry));
        ModuleMetrics {
            entry,
            hub: Arc::downgrade(&self.inner),
        }
    }

    /// Removes `instance`'s families (its module was unloaded).
    pub fn detach(&self, instance: &str) {
        lock(&self.inner.entries).remove(instance);
    }

    /// The full names of every exported module family, sorted (for tests and diagnostics).
    pub fn family_names(&self) -> Vec<String> {
        let entries = lock(&self.inner.entries);
        let mut names: Vec<String> = entries
            .values()
            .flat_map(|e| lock(&e.families).keys().cloned().collect::<Vec<_>>())
            .collect();
        names.sort();
        names.dedup();
        names
    }

    pub(crate) fn collector(&self) -> HubCollector {
        HubCollector {
            inner: Arc::clone(&self.inner),
        }
    }
}

fn new_entry(instance: &str, kind: &str) -> Arc<Entry> {
    let kind_part: String = kind
        .chars()
        .map(|c| match c {
            'a'..='z' | '0'..='9' => c,
            'A'..='Z' => c.to_ascii_lowercase(),
            _ => '_',
        })
        .collect();
    Arc::new(Entry {
        instance: instance.to_owned(),
        kind: kind.to_owned(),
        prefix: format!("rustworld_module_{kind_part}_"),
        families: Mutex::new(BTreeMap::new()),
        overflow: Counter::default(),
    })
}

fn valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    name.len() <= MAX_NAME
        && chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// A module instance's handle for registering its families (`Ctx::metrics`). Cheap to clone.
#[derive(Debug, Clone)]
pub struct ModuleMetrics {
    entry: Arc<Entry>,
    hub: Weak<HubInner>,
}

impl ModuleMetrics {
    /// A handle whose families no scrape ever sees: for tests and modules run without a core.
    pub fn detached(instance: &str, kind: &str) -> ModuleMetrics {
        ModuleMetrics {
            entry: new_entry(instance, kind),
            hub: Weak::new(),
        }
    }

    /// The full name a family `name` gets: `rustworld_module_<kind>_<name>` (a counter's samples add `_total`).
    pub fn full_name(&self, name: &str) -> String {
        format!("{}{name}", self.entry.prefix)
    }

    /// Registers a counter family with `labels`; its samples are `rustworld_module_<kind>_<name>_total`.
    pub fn counter(
        &self,
        name: &str,
        help: &str,
        labels: &[&str],
    ) -> Result<CounterVec, MetricsError> {
        let fam = self.register(name, help, labels, Type::Counter, &[])?;
        Ok(CounterVec { fam })
    }

    /// Registers a gauge family with `labels`.
    pub fn gauge(&self, name: &str, help: &str, labels: &[&str]) -> Result<GaugeVec, MetricsError> {
        let fam = self.register(name, help, labels, Type::Gauge, &[])?;
        Ok(GaugeVec { fam })
    }

    /// Registers a histogram family with `labels` and upper bucket bounds `buckets` (increasing; `+Inf` is added).
    pub fn histogram(
        &self,
        name: &str,
        help: &str,
        labels: &[&str],
        buckets: &[f64],
    ) -> Result<HistogramVec, MetricsError> {
        let full = self.full_name(name);
        if buckets.is_empty()
            || buckets.len() > MAX_BUCKETS
            || buckets.iter().any(|b| !b.is_finite())
            || buckets.windows(2).any(|w| w[0] >= w[1])
        {
            return Err(MetricsError::InvalidBuckets(full));
        }
        let fam = self.register(name, help, labels, Type::Histogram, buckets)?;
        Ok(HistogramVec { fam })
    }

    fn register(
        &self,
        name: &str,
        help: &str,
        labels: &[&str],
        ty: Type,
        buckets: &[f64],
    ) -> Result<Arc<FamilyData>, MetricsError> {
        if !valid_name(name) || RESERVED_SUFFIXES.iter().any(|s| name.ends_with(s)) {
            return Err(MetricsError::InvalidName(name.to_owned()));
        }
        if labels.len() > MAX_LABELS {
            return Err(MetricsError::TooManyLabels);
        }
        for (i, l) in labels.iter().enumerate() {
            if !valid_name(l)
                || ["instance", "le", "quantile"].contains(l)
                || labels[..i].contains(l)
            {
                return Err(MetricsError::InvalidLabel((*l).to_owned()));
            }
        }
        let full = self.full_name(name);
        if RESERVED.contains(&full.as_str()) {
            return Err(MetricsError::Conflict(full));
        }
        let shape = Shape {
            ty,
            help: help.to_owned(),
            labels: labels.iter().map(|l| (*l).to_owned()).collect(),
            buckets: buckets.to_vec(),
        };
        // Another instance of the same kind exports the name too: the shapes must agree.
        if let Some(hub) = self.hub.upgrade() {
            let others: Vec<Arc<Entry>> = lock(&hub.entries)
                .values()
                .filter(|e| e.kind == self.entry.kind && !Arc::ptr_eq(e, &self.entry))
                .cloned()
                .collect();
            for e in others {
                if lock(&e.families)
                    .get(&full)
                    .is_some_and(|f| f.shape != shape)
                {
                    return Err(MetricsError::Conflict(full));
                }
            }
        }
        let mut families = lock(&self.entry.families);
        if let Some(existing) = families.get(&full) {
            return if existing.shape == shape {
                Ok(Arc::clone(existing))
            } else {
                Err(MetricsError::Conflict(full))
            };
        }
        if families.len() >= MAX_FAMILIES {
            return Err(MetricsError::TooManyFamilies);
        }
        let fam = Arc::new(FamilyData {
            shape,
            series: Mutex::new(BTreeMap::new()),
            overflow: self.entry.overflow.clone(),
        });
        families.insert(full, Arc::clone(&fam));
        Ok(fam)
    }
}

/// A registered counter family: [`CounterVec::with`] gives the counter of one label value set.
#[derive(Debug, Clone)]
pub struct CounterVec {
    fam: Arc<FamilyData>,
}

impl CounterVec {
    /// The counter for `values`, one per label in registration order. Keep it if you increment it often.
    pub fn with(&self, values: &[&str]) -> Counter {
        match self.fam.series(values) {
            Series::Counter(c) => c,
            // A family's series always have its type.
            _ => Counter::default(),
        }
    }

    /// Adds 1 to the counter for `values`.
    pub fn inc(&self, values: &[&str]) {
        self.with(values).inc();
    }
}

/// A registered gauge family: [`GaugeVec::with`] gives the gauge of one label value set.
#[derive(Debug, Clone)]
pub struct GaugeVec {
    fam: Arc<FamilyData>,
}

impl GaugeVec {
    /// The gauge for `values`, one per label in registration order.
    pub fn with(&self, values: &[&str]) -> Gauge {
        match self.fam.series(values) {
            Series::Gauge(g) => g,
            _ => Gauge::default(),
        }
    }

    /// Sets the gauge for `values` to `v`.
    pub fn set(&self, values: &[&str], v: i64) {
        self.with(values).set(v);
    }
}

/// A registered histogram family: [`HistogramVec::with`] gives the histogram of one label value set.
#[derive(Debug, Clone)]
pub struct HistogramVec {
    fam: Arc<FamilyData>,
}

impl HistogramVec {
    /// The histogram for `values`, one per label in registration order.
    pub fn with(&self, values: &[&str]) -> Histogram {
        match self.fam.series(values) {
            Series::Histogram(h) => h,
            _ => Histogram::new(self.fam.shape.buckets.iter().copied()),
        }
    }

    /// Records `v` in the histogram for `values`.
    pub fn observe(&self, values: &[&str], v: f64) {
        self.with(values).observe(v);
    }
}

/// A family as one instance exports it.
type Exported = (Arc<Entry>, Arc<FamilyData>);

/// Encodes every instance's families, merged by name, and the overflow counter.
#[derive(Debug)]
pub(crate) struct HubCollector {
    inner: Arc<HubInner>,
}

impl Collector for HubCollector {
    fn encode(&self, mut encoder: DescriptorEncoder) -> Result<(), std::fmt::Error> {
        let entries: Vec<Arc<Entry>> = lock(&self.inner.entries).values().cloned().collect();
        let mut by_name: BTreeMap<String, Vec<Exported>> = BTreeMap::new();
        for e in &entries {
            for (name, fam) in lock(&e.families).iter() {
                by_name
                    .entry(name.clone())
                    .or_default()
                    .push((Arc::clone(e), Arc::clone(fam)));
            }
        }
        for (name, list) in &by_name {
            let Some((_, first)) = list.first() else {
                continue;
            };
            let shape = first.shape.clone();
            let metric_type = match shape.ty {
                Type::Counter => MetricType::Counter,
                Type::Gauge => MetricType::Gauge,
                Type::Histogram => MetricType::Histogram,
            };
            let mut metric = encoder.encode_descriptor(name, &shape.help, None, metric_type)?;
            for (e, fam) in list.iter().filter(|(_, f)| f.shape == shape) {
                let series = lock(&fam.series).clone();
                for (values, s) in &series {
                    let labels: Vec<(&str, &str)> =
                        std::iter::once(("instance", e.instance.as_str()))
                            .chain(
                                shape
                                    .labels
                                    .iter()
                                    .map(String::as_str)
                                    .zip(values.iter().map(String::as_str)),
                            )
                            .collect();
                    s.encode(metric.encode_family(&labels)?)?;
                }
            }
        }
        if !entries.is_empty() {
            let mut metric = encoder.encode_descriptor(
                "rustworld_module_metric_series_overflow",
                "Module metric samples not exported: past the series bound of their family, or with the wrong number of \
                 label values",
                None,
                MetricType::Counter,
            )?;
            for e in &entries {
                let labels = [("instance", e.instance.as_str()), ("kind", e.kind.as_str())];
                e.overflow.encode(metric.encode_family(&labels)?)?;
            }
        }
        Ok(())
    }
}
