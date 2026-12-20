//! The families recorded where things happen: the core actor, the module host, the hot upgrade, the HTTP API and the
//! database pools.

use std::sync::atomic::AtomicU64;

use prometheus_client::encoding::EncodeLabelSet;
use prometheus_client::metrics::counter::Counter;
use prometheus_client::metrics::family::Family;
use prometheus_client::metrics::gauge::Gauge;
use prometheus_client::metrics::histogram::Histogram;
use prometheus_client::registry::Registry;

/// Buckets of the latency histograms (HTTP requests, database acquires), in seconds.
pub const LATENCY_BUCKETS: [f64; 12] = [
    0.001, 0.0025, 0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0,
];

/// Buckets of the hot-upgrade freeze histogram, in seconds.
pub const FREEZE_BUCKETS: [f64; 11] = [
    0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.0, 5.0, 10.0,
];

type HistogramCtor = fn() -> Histogram;

fn latency_histogram() -> Histogram {
    Histogram::new(LATENCY_BUCKETS)
}

#[derive(Debug, Clone, Hash, PartialEq, Eq, EncodeLabelSet)]
struct KindLabel {
    kind: &'static str,
}

#[derive(Debug, Clone, Hash, PartialEq, Eq, EncodeLabelSet)]
struct OutcomeLabels {
    kind: &'static str,
    outcome: &'static str,
}

#[derive(Debug, Clone, Hash, PartialEq, Eq, EncodeLabelSet)]
struct GoneLabels {
    instance: String,
    kind: String,
    reason: &'static str,
}

/// The core actor's families: the mesh link, actions, event deliveries, presence and user pools.
#[derive(Debug, Clone)]
pub struct CoreMetrics {
    linked: Gauge,
    relinks: Counter,
    lost: Counter,
    submitted: Family<KindLabel, Counter>,
    outcomes: Family<OutcomeLabels, Counter>,
    delivered: Family<KindLabel, Counter>,
    introduced: Counter,
    collisions: Counter,
    pool_users: Family<InstanceLabels, Gauge>,
    pool_spawned: Family<InstanceLabels, Counter>,
    pool_refused: Family<InstanceLabels, Counter>,
    pool_gone: Family<GoneLabels, Counter>,
}

impl CoreMetrics {
    pub(crate) fn register(r: &mut Registry) -> CoreMetrics {
        let m = CoreMetrics {
            linked: Gauge::default(),
            relinks: Counter::default(),
            lost: Counter::default(),
            submitted: Family::default(),
            outcomes: Family::default(),
            delivered: Family::default(),
            introduced: Counter::default(),
            collisions: Counter::default(),
            pool_users: Family::default(),
            pool_spawned: Family::default(),
            pool_refused: Family::default(),
            pool_gone: Family::default(),
        };
        r.register(
            "rustworld_mesh_linked",
            "1 while the mesh link is up, 0 while it is down",
            m.linked.clone(),
        );
        r.register(
            "rustworld_mesh_relinks",
            "Times the mesh link came up again after the first link of this process",
            m.relinks.clone(),
        );
        r.register(
            "rustworld_mesh_lost",
            "Times the mesh link was lost",
            m.lost.clone(),
        );
        r.register(
            "rustworld_actions_submitted",
            "Actions submitted to the mesh (by modules and by the core), by action kind",
            m.submitted.clone(),
        );
        r.register(
            "rustworld_action_outcomes",
            "Outcomes of submitted actions (confirmed, refused, timed_out), by action kind",
            m.outcomes.clone(),
        );
        r.register(
            "rustworld_events_delivered",
            "Events delivered into module inboxes, by event kind (one per module that got it)",
            m.delivered.clone(),
        );
        r.register(
            "rustworld_presence_introduced",
            "Module pseudo-users introduced (confirmed by the mesh)",
            m.introduced.clone(),
        );
        r.register(
            "rustworld_presence_nick_collisions",
            "Pseudo-user introductions refused because the nick was taken or not granted (the module fails)",
            m.collisions.clone(),
        );
        r.register(
            "rustworld_pool_users",
            "Landed users of a module's user pool",
            m.pool_users.clone(),
        );
        r.register(
            "rustworld_pool_spawned",
            "Users of a module's user pool the core was asked to introduce; each later lands, is refused or is forgotten with its module",
            m.pool_spawned.clone(),
        );
        r.register(
            "rustworld_pool_refused",
            "Users of a module's user pool that never landed (refused, timed out, link lost)",
            m.pool_refused.clone(),
        );
        r.register(
            "rustworld_pool_gone",
            "Landed users of a module's user pool that left the network, by reason (quit, killed, collided, split)",
            m.pool_gone.clone(),
        );
        m
    }

    /// The mesh link came up; `relink` when it was up before in this process.
    pub fn link_up(&self, relink: bool) {
        self.linked.set(1);
        if relink {
            self.relinks.inc();
        }
    }

    /// The mesh link was lost.
    pub fn link_lost(&self) {
        self.linked.set(0);
        self.lost.inc();
    }

    /// An action of `kind` was handed to the mesh (or failed to be).
    pub fn action_submitted(&self, kind: &'static str) {
        self.submitted.get_or_create(&KindLabel { kind }).inc();
    }

    /// An action of `kind` ended with `outcome` (`confirmed`, `refused` or `timed_out`).
    pub fn action_outcome(&self, kind: &'static str, outcome: &'static str) {
        self.outcomes
            .get_or_create(&OutcomeLabels { kind, outcome })
            .inc();
    }

    /// An event of `kind` went into a module's inbox.
    pub fn event_delivered(&self, kind: &'static str) {
        self.delivered.get_or_create(&KindLabel { kind }).inc();
    }

    /// A module pseudo-user's introduction was confirmed.
    pub fn pseudo_introduced(&self) {
        self.introduced.inc();
    }

    /// A module pseudo-user's introduction was refused for a nick collision.
    pub fn nick_collision(&self) {
        self.collisions.inc();
    }

    /// `instance` of `kind` has `n` landed pool users.
    pub fn pool_users(&self, instance: &str, kind: &str, n: i64) {
        self.pool_users
            .get_or_create(&labels(instance, kind))
            .set(n);
    }

    /// The core was asked to introduce a pool user of `instance` of `kind` (counted whatever becomes of it, so
    /// [`Self::pool_refused`] never counts more).
    pub fn pool_spawned(&self, instance: &str, kind: &str) {
        self.pool_spawned
            .get_or_create(&labels(instance, kind))
            .inc();
    }

    /// A pool user of `instance` of `kind` never landed.
    pub fn pool_refused(&self, instance: &str, kind: &str) {
        self.pool_refused
            .get_or_create(&labels(instance, kind))
            .inc();
    }

    /// A landed pool user of `instance` of `kind` left the network for `reason` (`quit`, `killed`, `collided`,
    /// `split`).
    pub fn pool_gone(&self, instance: &str, kind: &str, reason: &'static str) {
        self.pool_gone
            .get_or_create(&GoneLabels {
                instance: instance.to_owned(),
                kind: kind.to_owned(),
                reason,
            })
            .inc();
    }

    /// Delivered events of `kind` so far (for tests).
    pub fn delivered(&self, kind: &'static str) -> u64 {
        self.delivered.get_or_create(&KindLabel { kind }).get()
    }
}

#[derive(Debug, Clone, Hash, PartialEq, Eq, EncodeLabelSet)]
struct InstanceLabels {
    instance: String,
    kind: String,
}

#[derive(Debug, Clone, Hash, PartialEq, Eq, EncodeLabelSet)]
struct FailureLabels {
    instance: String,
    kind: String,
    reason: &'static str,
}

/// Why a module instance went down without being asked to.
#[derive(Debug, Clone, Copy, Hash, PartialEq, Eq)]
pub enum FailureReason {
    /// Its task panicked.
    Panic,
    /// Its `init` returned an error.
    Init,
    /// Its inbox stayed full too long and it was unloaded.
    Overflow,
    /// Anything else: its task ended by itself, or the core failed it.
    Other,
}

impl FailureReason {
    /// The `reason` label value.
    pub fn as_str(self) -> &'static str {
        match self {
            FailureReason::Panic => "panic",
            FailureReason::Init => "init",
            FailureReason::Overflow => "overflow",
            FailureReason::Other => "other",
        }
    }
}

/// The module host's families: loads, reloads and failures per instance.
#[derive(Debug, Clone)]
pub struct HostMetrics {
    loads: Family<InstanceLabels, Counter>,
    reloads: Family<InstanceLabels, Counter>,
    failures: Family<FailureLabels, Counter>,
}

impl HostMetrics {
    pub(crate) fn register(r: &mut Registry) -> HostMetrics {
        let m = HostMetrics {
            loads: Family::default(),
            reloads: Family::default(),
            failures: Family::default(),
        };
        r.register(
            "rustworld_module_loads",
            "Module loads (the first load, each reload and each load after an unload or failure)",
            m.loads.clone(),
        );
        r.register(
            "rustworld_module_reloads",
            "Module reloads (unload and load again)",
            m.reloads.clone(),
        );
        r.register(
            "rustworld_module_failures",
            "Modules that went down unasked: panic, init failure, inbox overflow or other",
            m.failures.clone(),
        );
        m
    }

    /// `instance` of `kind` was loaded.
    pub fn loaded(&self, instance: &str, kind: &str) {
        self.loads.get_or_create(&labels(instance, kind)).inc();
    }

    /// `instance` of `kind` was reloaded.
    pub fn reloaded(&self, instance: &str, kind: &str) {
        self.reloads.get_or_create(&labels(instance, kind)).inc();
    }

    /// `instance` of `kind` went down for `reason`.
    pub fn failed(&self, instance: &str, kind: &str, reason: FailureReason) {
        self.failures
            .get_or_create(&FailureLabels {
                instance: instance.to_owned(),
                kind: kind.to_owned(),
                reason: reason.as_str(),
            })
            .inc();
    }
}

fn labels(instance: &str, kind: &str) -> InstanceLabels {
    InstanceLabels {
        instance: instance.to_owned(),
        kind: kind.to_owned(),
    }
}

#[derive(Debug, Clone, Hash, PartialEq, Eq, EncodeLabelSet)]
struct ResultLabel {
    result: &'static str,
}

/// The hot upgrade's families. The old process counts the upgrades that failed (it runs on); the new process counts
/// the one that started it and records its freeze.
#[derive(Debug, Clone)]
pub struct UpgradeMetrics {
    upgrades: Family<ResultLabel, Counter>,
    last_freeze: Gauge<f64, AtomicU64>,
    freeze: Histogram,
}

impl UpgradeMetrics {
    pub(crate) fn register(r: &mut Registry) -> UpgradeMetrics {
        let m = UpgradeMetrics {
            upgrades: Family::default(),
            last_freeze: Gauge::default(),
            freeze: Histogram::new(FREEZE_BUCKETS),
        };
        r.register(
            "rustworld_upgrades",
            "Hot upgrades, by result: failed ones in the process that ran on, the succeeded one in the process it \
             started",
            m.upgrades.clone(),
        );
        r.register(
            "rustworld_upgrade_last_freeze_seconds",
            "How long the hot upgrade that started this process kept the core frozen",
            m.last_freeze.clone(),
        );
        r.register(
            "rustworld_upgrade_freeze_seconds",
            "How long hot upgrades kept the core frozen",
            m.freeze.clone(),
        );
        m
    }

    /// The upgrade that started this process succeeded after a freeze of `freeze_secs`.
    pub fn succeeded(&self, freeze_secs: f64) {
        self.upgrades
            .get_or_create(&ResultLabel {
                result: "succeeded",
            })
            .inc();
        self.last_freeze.set(freeze_secs);
        self.freeze.observe(freeze_secs);
    }

    /// An upgrade failed and this process runs on.
    pub fn failed(&self) {
        self.upgrades
            .get_or_create(&ResultLabel { result: "failed" })
            .inc();
    }
}

#[derive(Debug, Clone, Hash, PartialEq, Eq, EncodeLabelSet)]
struct RequestLabels {
    route: String,
    status: &'static str,
}

#[derive(Debug, Clone, Hash, PartialEq, Eq, EncodeLabelSet)]
struct RouteLabel {
    route: String,
}

/// The HTTP API's families.
#[derive(Debug, Clone)]
pub struct ApiMetrics {
    requests: Family<RequestLabels, Counter>,
    duration: Family<RouteLabel, Histogram, HistogramCtor>,
}

impl Default for ApiMetrics {
    /// Families registered nowhere: for an API server run without a metrics registry.
    fn default() -> ApiMetrics {
        ApiMetrics {
            requests: Family::default(),
            duration: Family::new_with_constructor(latency_histogram as HistogramCtor),
        }
    }
}

impl ApiMetrics {
    pub(crate) fn register(r: &mut Registry) -> ApiMetrics {
        let m = ApiMetrics::default();
        r.register(
            "rustworld_api_requests",
            "HTTP API requests, by route template and status class (2xx, 4xx, ...)",
            m.requests.clone(),
        );
        r.register(
            "rustworld_api_request_duration_seconds",
            "HTTP API request duration, by route template",
            m.duration.clone(),
        );
        m
    }

    /// A request to `route` (a template, never the raw path) answered `status` after `secs`.
    pub fn request(&self, route: &str, status: u16, secs: f64) {
        let class = match status {
            100..=199 => "1xx",
            200..=299 => "2xx",
            300..=399 => "3xx",
            400..=499 => "4xx",
            _ => "5xx",
        };
        self.requests
            .get_or_create(&RequestLabels {
                route: route.to_owned(),
                status: class,
            })
            .inc();
        self.duration
            .get_or_create(&RouteLabel {
                route: route.to_owned(),
            })
            .observe(secs);
    }
}

#[derive(Debug, Clone, Hash, PartialEq, Eq, EncodeLabelSet)]
struct PoolLabel {
    pool: String,
}

/// The database pools' families recorded by the core's own database work (health checks).
#[derive(Debug, Clone)]
pub struct DbMetrics {
    acquire: Family<PoolLabel, Histogram, HistogramCtor>,
    errors: Family<PoolLabel, Counter>,
}

impl Default for DbMetrics {
    /// Families registered nowhere: for pools started without a metrics registry.
    fn default() -> DbMetrics {
        DbMetrics {
            acquire: Family::new_with_constructor(latency_histogram as HistogramCtor),
            errors: Family::default(),
        }
    }
}

impl DbMetrics {
    pub(crate) fn register(r: &mut Registry) -> DbMetrics {
        let m = DbMetrics::default();
        r.register(
            "rustworld_db_acquire_wait_seconds",
            "Time to acquire a connection from the pool, measured by the core's own database work (health checks)",
            m.acquire.clone(),
        );
        r.register(
            "rustworld_db_query_errors",
            "Failed queries and acquires of the core's own database work (health checks), by pool",
            m.errors.clone(),
        );
        m
    }

    /// Acquiring a connection of `pool` took `secs`.
    pub fn acquired(&self, pool: &str, secs: f64) {
        self.acquire
            .get_or_create(&PoolLabel {
                pool: pool.to_owned(),
            })
            .observe(secs);
    }

    /// A query or acquire on `pool` failed.
    pub fn query_error(&self, pool: &str) {
        self.errors
            .get_or_create(&PoolLabel {
                pool: pool.to_owned(),
            })
            .inc();
    }
}
