//! Values read at scrape time: module status, database pools, the audit queue, logging drops and the network size.
//!
//! The scrape handler gathers a [`ScrapeView`] (some of it needs an answer from the core actor) and hands it to
//! [`crate::Metrics::render`], which keeps it here for the encoding that follows. The network size comes from a
//! function the core installs ([`crate::Metrics::set_network_source`]), which reads its latest live state.

use std::sync::{Arc, Mutex, PoisonError};

use prometheus_client::collector::Collector;
use prometheus_client::encoding::{DescriptorEncoder, EncodeLabelSet, EncodeMetric};

type Labels<'a, const N: usize> = [(&'static str, &'a str); N];
use prometheus_client::metrics::MetricType;
use prometheus_client::metrics::counter::ConstCounter;

use crate::const_gauge;

/// The network as the core's latest live state has it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NetworkSize {
    /// Users (clients and pseudo-users).
    pub users: u64,
    /// Channels.
    pub channels: u64,
    /// Members of the network config.
    pub servers: u64,
    /// Members of the network config linked on our side of the mesh.
    pub servers_linked: u64,
}

/// One module instance as the host reports it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModuleView {
    /// Instance name.
    pub instance: String,
    /// Kind.
    pub kind: String,
    /// `running`, `stopping`, `stopped` or `failed`.
    pub state: &'static str,
    /// Deliveries waiting in its inbox.
    pub inbox_depth: u64,
    /// Its inbox's capacity.
    pub inbox_capacity: u64,
    /// Directed events lost to a full inbox, since its load.
    pub dropped: u64,
    /// Resyncs after falling behind, since its load.
    pub resyncs: u64,
    /// Events skipped while stale, since its load.
    pub skipped: u64,
    /// Log records lost to a full inbox, since its load.
    pub log_dropped: u64,
    /// Registration checks answered `OK` by the core because the module could not take them, since its load.
    pub checks_failed_open: u64,
}

/// One database pool.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PoolView {
    /// The pool's name.
    pub name: String,
    /// Open connections.
    pub size: u64,
    /// Idle connections.
    pub idle: u64,
    /// The last health check succeeded.
    pub healthy: bool,
}

/// The audit log's database side.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AuditView {
    /// Records waiting for the database.
    pub queued: u64,
    /// Records stored.
    pub written: u64,
    /// Records dropped because the queue was full.
    pub dropped: u64,
    /// Failed write attempts (each retried, or its batch discarded after too many).
    pub write_failures: u64,
    /// Records discarded after the database rejected their batch too many times.
    pub discarded: u64,
}

/// The logger's sinks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LogView {
    /// Lines dropped by IRC sinks (their queue was full: the rate limit held them back).
    pub irc_dropped: u64,
    /// Lines dropped by file sinks (their writer fell behind).
    pub file_dropped: u64,
    /// Lines IRC sinks handed out for posting (drop reports included).
    pub irc_sent: u64,
}

/// Everything read at scrape time besides the network size.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScrapeView {
    /// Every module instance ever loaded; empty when the core did not answer.
    pub modules: Vec<ModuleView>,
    /// Every database pool.
    pub pools: Vec<PoolView>,
    /// The audit log, if `[audit]` is configured.
    pub audit: Option<AuditView>,
    /// The logger, if installed.
    pub log: Option<LogView>,
}

type NetworkSource = Arc<dyn Fn() -> NetworkSize + Send + Sync>;

/// Encodes the latest [`ScrapeView`] and the network size.
#[derive(Default)]
pub(crate) struct ViewCollector {
    view: Mutex<ScrapeView>,
    network: Mutex<Option<NetworkSource>>,
}

impl std::fmt::Debug for ViewCollector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ViewCollector").finish_non_exhaustive()
    }
}

impl ViewCollector {
    pub(crate) fn set_view(&self, view: ScrapeView) {
        *self.view.lock().unwrap_or_else(PoisonError::into_inner) = view;
    }

    pub(crate) fn set_network(&self, source: NetworkSource) {
        *self.network.lock().unwrap_or_else(PoisonError::into_inner) = Some(source);
    }
}

/// A per-module family: name, help, type and how to read its value.
type Row = (
    &'static str,
    &'static str,
    MetricType,
    fn(&ModuleView) -> u64,
);

/// The module states `rustworld_module_state` reports, one series each.
const MODULE_STATES: [&str; 4] = ["running", "stopping", "stopped", "failed"];

/// A family with one sample per `(labels, value)`; nothing at all without samples.
fn family<L: EncodeLabelSet>(
    encoder: &mut DescriptorEncoder,
    name: &str,
    help: &str,
    metric_type: MetricType,
    samples: Vec<(L, u64)>,
) -> Result<(), std::fmt::Error> {
    if samples.is_empty() {
        return Ok(());
    }
    let mut metric = encoder.encode_descriptor(name, help, None, metric_type)?;
    for (l, v) in &samples {
        let sample = metric.encode_family(l)?;
        match metric_type {
            MetricType::Counter => ConstCounter::new(*v).encode(sample)?,
            // Values here stay far below 2^53, where f64 is exact.
            _ => const_gauge(*v as f64).encode(sample)?,
        }
    }
    Ok(())
}

/// A family with a single unlabelled sample.
fn single(
    encoder: &mut DescriptorEncoder,
    name: &str,
    help: &str,
    metric_type: MetricType,
    v: u64,
) -> Result<(), std::fmt::Error> {
    let metric = encoder.encode_descriptor(name, help, None, metric_type)?;
    match metric_type {
        MetricType::Counter => ConstCounter::new(v).encode(metric),
        _ => const_gauge(v as f64).encode(metric),
    }
}

impl Collector for ViewCollector {
    fn encode(&self, mut encoder: DescriptorEncoder) -> Result<(), std::fmt::Error> {
        let network = self
            .network
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(source) = network {
            let n = source();
            let gauge = MetricType::Gauge;
            single(
                &mut encoder,
                "rustworld_network_users",
                "Users on the network, as the live state has them",
                gauge,
                n.users,
            )?;
            single(
                &mut encoder,
                "rustworld_network_channels",
                "Channels on the network",
                gauge,
                n.channels,
            )?;
            single(
                &mut encoder,
                "rustworld_network_servers",
                "Members of the network config",
                gauge,
                n.servers,
            )?;
            single(
                &mut encoder,
                "rustworld_network_servers_linked",
                "Members of the network config linked on our side of the mesh",
                gauge,
                n.servers_linked,
            )?;
        }
        let view = self.view.lock().unwrap_or_else(PoisonError::into_inner);
        encode_modules(&mut encoder, &view.modules)?;
        encode_pools(&mut encoder, &view.pools)?;
        if let Some(a) = view.audit {
            encode_audit(&mut encoder, a)?;
        }
        if let Some(l) = view.log {
            encode_log(&mut encoder, l)?;
        }
        Ok(())
    }
}

fn encode_modules(
    encoder: &mut DescriptorEncoder,
    modules: &[ModuleView],
) -> Result<(), std::fmt::Error> {
    if !modules.is_empty() {
        let mut metric = encoder.encode_descriptor(
            "rustworld_module_state",
            "1 for the state each module instance is in (running, stopping, stopped, failed), 0 for the others",
            None,
            MetricType::Gauge,
        )?;
        for m in modules {
            for state in MODULE_STATES {
                let l: Labels<3> = [
                    ("instance", &m.instance),
                    ("kind", &m.kind),
                    ("state", state),
                ];
                let v = if m.state == state { 1.0 } else { 0.0 };
                const_gauge(v).encode(metric.encode_family(&l)?)?;
            }
        }
    }

    let rows: [Row; 7] = [
        (
            "rustworld_module_inbox_depth",
            "Deliveries waiting in the module's inbox",
            MetricType::Gauge,
            |m| m.inbox_depth,
        ),
        (
            "rustworld_module_inbox_capacity",
            "Capacity of the module's inbox",
            MetricType::Gauge,
            |m| m.inbox_capacity,
        ),
        (
            "rustworld_module_events_dropped",
            "Directed events lost to the module's full inbox, since its load",
            MetricType::Counter,
            |m| m.dropped,
        ),
        (
            "rustworld_module_resyncs",
            "Resyncs of the module after it fell behind, since its load",
            MetricType::Counter,
            |m| m.resyncs,
        ),
        (
            "rustworld_module_events_skipped",
            "Network events skipped while the module was stale, since its load",
            MetricType::Counter,
            |m| m.skipped,
        ),
        (
            "rustworld_module_log_records_dropped",
            "Log records lost to the module's full inbox, since its load",
            MetricType::Counter,
            |m| m.log_dropped,
        ),
        (
            "rustworld_module_checks_failed_open",
            "Registration checks for the module that the core answered OK itself, since its load",
            MetricType::Counter,
            |m| m.checks_failed_open,
        ),
    ];
    for (name, help, t, value) in rows {
        let samples: Vec<(Labels<2>, u64)> = modules
            .iter()
            .map(|m| {
                (
                    [("instance", m.instance.as_str()), ("kind", m.kind.as_str())],
                    value(m),
                )
            })
            .collect();
        family(encoder, name, help, t, samples)?;
    }
    Ok(())
}

fn encode_pools(
    encoder: &mut DescriptorEncoder,
    pools: &[PoolView],
) -> Result<(), std::fmt::Error> {
    if pools.is_empty() {
        return Ok(());
    }
    family(
        encoder,
        "rustworld_db_pool_size",
        "Open connections of the pool, idle or in use",
        MetricType::Gauge,
        pools
            .iter()
            .map(|p| ([("pool", p.name.as_str())], p.size))
            .collect(),
    )?;
    let mut metric = encoder.encode_descriptor(
        "rustworld_db_pool_connections",
        "Open connections of the pool by state (idle, in_use)",
        None,
        MetricType::Gauge,
    )?;
    for p in pools {
        let in_use = p.size.saturating_sub(p.idle);
        for (state, v) in [("idle", p.idle), ("in_use", in_use)] {
            let l: Labels<2> = [("pool", &p.name), ("state", state)];
            const_gauge(v as f64).encode(metric.encode_family(&l)?)?;
        }
    }
    family(
        encoder,
        "rustworld_db_pool_healthy",
        "1 when the pool's last health check succeeded",
        MetricType::Gauge,
        pools
            .iter()
            .map(|p| ([("pool", p.name.as_str())], u64::from(p.healthy)))
            .collect(),
    )
}

fn encode_audit(encoder: &mut DescriptorEncoder, a: AuditView) -> Result<(), std::fmt::Error> {
    let c = MetricType::Counter;
    single(
        encoder,
        "rustworld_audit_queue_depth",
        "Audit records waiting for the database",
        MetricType::Gauge,
        a.queued,
    )?;
    single(
        encoder,
        "rustworld_audit_records_written",
        "Audit records stored in the database",
        c,
        a.written,
    )?;
    single(
        encoder,
        "rustworld_audit_records_dropped",
        "Audit records dropped because the queue was full",
        c,
        a.dropped,
    )?;
    single(
        encoder,
        "rustworld_audit_write_failures",
        "Failed audit write attempts (retried)",
        c,
        a.write_failures,
    )?;
    single(
        encoder,
        "rustworld_audit_records_discarded",
        "Audit records discarded after the database rejected their batch repeatedly",
        c,
        a.discarded,
    )
}

fn encode_log(encoder: &mut DescriptorEncoder, l: LogView) -> Result<(), std::fmt::Error> {
    let sinks = [("irc", l.irc_dropped), ("file", l.file_dropped)];
    family(
        encoder,
        "rustworld_log_lines_dropped",
        "Log lines dropped by a sink, by sink kind (irc: the rate-limited queue was full; file: the writer fell behind)",
        MetricType::Counter,
        sinks
            .iter()
            .map(|(sink, v)| ([("sink", *sink)], *v))
            .collect(),
    )?;
    single(
        encoder,
        "rustworld_log_irc_lines_sent",
        "Lines IRC log sinks handed out for posting, after their rate limit",
        MetricType::Counter,
        l.irc_sent,
    )
}
