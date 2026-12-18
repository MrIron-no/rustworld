//! What the daemon builds from its config before anything touches the network (steps 2 to 6 of the `run` module
//! docs), and how it launches from there: [`prepare`], [`Prepared::launch`], the mesh backend ([`MeshPrep`],
//! [`BackendGuard`]) and the config conversions they use.

use std::collections::{BTreeMap, BTreeSet};
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Context;
use rustworld_api::{
    Access as TokenAccess, ApiServer, ApiSettings, ApiTls, MetricsServer, TokenSpec,
};
use rustworld_core::audit::{AuditLog, AuditWriter};
use rustworld_core::config::{
    self, Access, ApiConfig, ApiToken, AuditConfig, Backend, DatabaseConfig, MemberConfig,
};
use rustworld_core::handle::RehashHook;
use rustworld_core::handover::CoreHandoverBlob;
use rustworld_core::{Core, Manifest, Presence, Registry, RouteRegistrar, Scope, Services};
use rustworld_db::{DbConfig, DbRegistry, NotifyHub};
use rustworld_log::LogHandle;
use rustworld_log::config::LogConfig;
use rustworld_mesh::fake::{FakeControl, FakeMesh};
use rustworld_mesh::{MeshHandle, ServerId};
use rustworld_mesh_ircu3::config::SeedWait;
use rustworld_mesh_ircu3::{Ircu3Mesh, Ircu3Status, StartOptions};
use rustworld_metrics::Metrics;
use tokio::sync::{oneshot, watch};

use crate::api_bridge::HandleApi;
use crate::metrics::Scraper;
use crate::run::Daemon;
use crate::upgrade::status::{UpgradeStatus, Upgrades};

const TARGET: &str = "rustworld::core";
const API_TARGET: &str = "rustworld::api";

/// Environment variable that must be `1` for `backend = "fake"`.
const ALLOW_FAKE_ENV: &str = "RUSTWORLD_ALLOW_FAKE";

/// Parses and validates the raw `[logging]` table.
pub fn parse_log_config(raw: &toml::Table) -> anyhow::Result<LogConfig> {
    // The toml error's message only: never its `Display`, which may quote config source text.
    let cfg: LogConfig = toml::Value::Table(raw.clone())
        .try_into()
        .map_err(|e: toml::de::Error| anyhow::anyhow!("[logging]: {}", e.message()))?;
    cfg.validate().context("[logging]")?;
    Ok(cfg)
}

/// The WARN to log when the API serves plain HTTP (`tls` false) on `bind` and that is not a loopback socket address.
/// A `bind` that does not parse as a socket address (a host name) is warned too.
fn plain_http_warning(bind: &str, tls: bool) -> Option<String> {
    let loopback = bind
        .parse::<std::net::SocketAddr>()
        .is_ok_and(|a| a.ip().is_loopback());
    (!tls && !loopback).then(|| {
        format!(
            "API serving plain HTTP on a non-loopback address {bind}; bearer tokens travel in cleartext"
        )
    })
}

/// The ERROR to log when the metrics listener's task has ended with `result`: none for a clean stop.
fn metrics_end_error(
    result: Result<std::io::Result<()>, tokio::task::JoinError>,
) -> Option<String> {
    match result {
        Ok(Ok(())) => None,
        Ok(Err(e)) => Some(format!("metrics listener stopped: {e}")),
        Err(e) => Some(format!("metrics listener task failed: {e}")),
    }
}

/// The modules compiled into the binary, by kind.
pub fn registry() -> Registry {
    let mut registry = Registry::new();
    registry.register(rustworld_mod_debug::KIND, rustworld_mod_debug::factory);
    registry.register(rustworld_mod_s3test::KIND, rustworld_mod_s3test::factory);
    registry.register(
        rustworld_mod_ccontrol::KIND,
        rustworld_mod_ccontrol::factory,
    );
    registry.register(rustworld_mod_cloner::KIND, rustworld_mod_cloner::factory);
    registry.register(
        rustworld_mod_dronescan::KIND,
        rustworld_mod_dronescan::factory,
    );
    registry
}

/// What the daemon builds from its config before anything touches the network: steps 2 to 6 of the module docs.
pub struct Prepared {
    /// Path of `rustworld.toml`.
    pub path: PathBuf,
    /// The loaded config.
    pub loaded: config::LoadedConfig,
    log: LogHandle,
    registry: Registry,
    /// The mesh backend, until started.
    pub mesh: Option<MeshPrep>,
    db: Option<DbRegistry>,
    notify: Option<NotifyHub>,
    audit: Option<AuditLog>,
    audit_writer: Option<AuditWriter>,
    /// The API settings.
    pub settings: ApiSettings,
    tls: Option<ApiTls>,
    api: ApiServer,
    bridge: HandleApi,
    /// The process's metrics registry.
    metrics: Metrics,
    /// Renders scrapes; the core is attached at launch.
    scraper: Arc<Scraper>,
    /// The metrics listener's app, when `[metrics]` is configured.
    metrics_server: Option<MetricsServer>,
}

/// Loads the config, starts logging, registers the modules, prepares the mesh backend, connects the database pools and
/// starts the audit writer, creates the API server and loads its TLS files. Nothing touches the IRC network, except,
/// with `bootstrap`, fetching the network config from a seed when `[member]` joins from one and has no network cache
/// yet: that waits until a seed answers, telling `bootstrap` meanwhile (drop the future to give up). Without
/// `bootstrap` such a member is refused.
pub async fn prepare(path: &Path, bootstrap: Option<SeedWait<'_>>) -> anyhow::Result<Prepared> {
    let loaded = config::load(path)?;
    let log_cfg = parse_log_config(&loaded.core.logging)?;
    let log = rustworld_log::init(&log_cfg).context("cannot start logging")?;
    tracing::info!(target: TARGET, config = %path.display(), pid = std::process::id(), "rustworld starting");
    // The config was loaded before logging was up: report its warnings now.
    // Modules compiled into the binary.
    let registry = registry();
    let manifests = module_manifests(&registry, &loaded);

    for warning in config::warnings(&loaded.core)
        .into_iter()
        .chain(config::log_sink_warnings(
            &loaded.core,
            &log_channels(&manifests),
        ))
        .chain(config::irc_sink_via_warnings(
            &loaded.core,
            &pseudo_instances(&manifests),
        ))
    {
        tracing::warn!(target: TARGET, "{}: {warning}", path.display());
    }
    for warning in config::file_warnings(&loaded, path, ircu3_platform::effective_uid()) {
        tracing::warn!(target: TARGET, "{warning}");
    }

    let allow_fake = std::env::var(ALLOW_FAKE_ENV).ok();
    let mesh = prepare_mesh(
        &loaded.core.member,
        &loaded.base_dir,
        module_scopes(&loaded, &manifests),
        allow_fake.as_deref(),
        bootstrap,
    )
    .await?;

    // The metrics registry, built once and handed to everything that records.
    let metrics = Metrics::new(crate::metrics::build_info());

    // Databases: the shared [database.*] pools now; a module's own pool is added when the module loads. Pools connect
    // lazily, so an empty registry costs nothing.
    let db =
        DbRegistry::connect_with_metrics(&db_configs(&loaded.core.database), metrics.db().clone());
    let notify = NotifyHub::new(db.clone());
    let (db, notify) = (Some(db), Some(notify));
    let (audit, audit_writer) = start_audit(loaded.core.audit.as_ref(), db.as_ref()).unzip();

    // API server. Its core side is filled in once the core has started (see `HandleApi`).
    let settings = api_settings(&loaded.core.api);
    let tls = settings.tls().as_ref().map(ApiTls::load).transpose()?;
    let bridge = HandleApi::new(audit.clone());
    let api =
        ApiServer::new(&settings, Arc::new(bridge.clone())).with_metrics(metrics.api().clone());
    let scraper = Arc::new(Scraper::new(
        metrics.clone(),
        db.clone(),
        audit.clone(),
        Some(log.clone()),
    ));
    let metrics_server = loaded
        .core
        .metrics
        .as_ref()
        .map(|m| MetricsServer::new(m.token_hash.clone(), scraper.render_fn()));
    Ok(Prepared {
        path: path.to_path_buf(),
        loaded,
        log,
        registry,
        mesh: Some(mesh),
        db,
        notify,
        audit,
        audit_writer,
        settings,
        tls,
        api,
        bridge,
        metrics,
        scraper,
        metrics_server,
    })
}

/// Every enabled module is built from its file by its kind's factory (which runs no module code beyond parsing the
/// config), so an unknown kind and the module's own config errors are reported before anything starts.
pub fn check_modules(registry: &Registry, loaded: &config::LoadedConfig) -> anyhow::Result<()> {
    for (entry, table) in &loaded.modules {
        let factory = registry.get(&entry.kind).ok_or_else(|| {
            anyhow::anyhow!(
                "module `{}`: unknown kind `{}` (this binary has: {})",
                entry.instance,
                entry.kind,
                registry.kinds().join(", ")
            )
        })?;
        factory(table).map_err(|e| {
            anyhow::anyhow!(
                "module `{}` ({}): {e}",
                entry.instance,
                entry.config.display()
            )
        })?;
    }
    Ok(())
}

impl Prepared {
    /// Builds every enabled module from its config file, to report an unknown kind or a module's own config error
    /// now (see [`check_modules`]).
    pub fn check_modules(&self) -> anyhow::Result<()> {
        check_modules(&self.registry, &self.loaded)
    }

    /// The metrics listener's bind address, when `[metrics]` is configured.
    pub fn metrics_bind(&self) -> Option<&str> {
        self.loaded.core.metrics.as_ref().map(|m| m.bind.as_str())
    }

    /// Step 7 on: starts the core on `mesh` (from `blob` when taking over), attaches the API bridge, serves the API
    /// on `listener` and the metrics on `metrics_listener` (when `[metrics]` is configured) and starts the IRC log
    /// sinks.
    pub async fn launch(
        self,
        mesh: MeshHandle,
        backend: BackendGuard,
        blob: Option<CoreHandoverBlob>,
        listener: std::net::TcpListener,
        metrics_listener: Option<std::net::TcpListener>,
        status: UpgradeStatus,
    ) -> anyhow::Result<Daemon> {
        let Prepared {
            path,
            loaded,
            log,
            registry,
            db,
            notify,
            audit,
            audit_writer,
            settings,
            tls,
            api,
            bridge,
            metrics,
            scraper,
            metrics_server,
            ..
        } = self;
        let member = (loaded.core.member.name.clone(), loaded.core.member.id);
        let api_fd = OwnedFd::from(
            listener
                .try_clone()
                .context("cannot duplicate the API listener")?,
        );
        let metrics_fd = metrics_listener
            .as_ref()
            .map(|l| l.try_clone().map(OwnedFd::from))
            .transpose()
            .context("cannot duplicate the metrics listener")?;
        let (upgrades, requests) = Upgrades::new(status);
        bridge.set_upgrades(upgrades.clone());

        // Core.
        let irc_sinks = log.irc_pumps();
        let services = Services {
            log: Some(log.clone()),
            db,
            notify,
            audit,
            routes: Some(Arc::new(ApiRoutes(api.clone()))),
            config_path: Some(path),
            on_rehash: Some(token_reloader(api.clone(), metrics_server.clone())),
            metrics: metrics.clone(),
            ..Services::default()
        };
        let core = match blob {
            Some(blob) => Core::start_restored(loaded, mesh, registry, services, blob),
            None => Core::start(loaded, mesh, registry, services),
        };

        // The API's view of the core, then the API itself.
        bridge.attach(core.clone()).await;
        scraper.attach(core.clone());
        if let Some(warning) = plain_http_warning(&settings.bind, tls.is_some()) {
            tracing::warn!(target: API_TARGET, "{warning}");
        }
        let (stop_tx, stop_rx) = oneshot::channel::<()>();
        // The metrics listener stops accepting together with the API (a stop, or an upgrade's commit).
        let (metrics_stop_tx, mut metrics_stop_rx) = watch::channel(false);
        let server = api
            .serve_listener(listener, tls, async move {
                let _ = stop_rx.await;
                metrics_stop_tx.send_replace(true);
            })
            .context("cannot start the API")?;
        if let (Some(server), Some(listener)) = (&metrics_server, metrics_listener) {
            let task = server
                .serve_listener(listener, async move {
                    let _ = metrics_stop_rx.wait_for(|stop| *stop).await;
                })
                .context("cannot start the metrics listener")?;
            tokio::spawn(async move {
                if let Some(error) = metrics_end_error(task.await) {
                    tracing::error!(target: API_TARGET, "{error}");
                }
            });
        }

        // IRC log sinks, one task each so every sink keeps its own rate.
        for mut pump in irc_sinks {
            let core = core.clone();
            tokio::spawn(async move {
                while let Some(line) = pump.next_line().await {
                    if core
                        .post_log_line(&line.via, &line.channel, &line.text)
                        .is_err()
                    {
                        break;
                    }
                }
            });
        }
        Ok(Daemon {
            core,
            backend,
            server,
            stop: Some(stop_tx),
            api_fd,
            metrics_fd,
            metrics,
            upgrades,
            requests,
            log,
            audit_writer,
            member,
        })
    }
}

/// The core's rehash hook: swaps the re-read `[[api.token]]` list into the API server, and `[metrics] token_hash`
/// into the metrics listener (its `bind` changes only with a restart or an upgrade).
fn token_reloader(api: ApiServer, metrics: Option<MetricsServer>) -> RehashHook {
    Arc::new(move |loaded: &config::LoadedConfig| {
        let tokens = token_specs(&loaded.core.api.token);
        let count = tokens.len();
        api.set_tokens(tokens);
        tracing::info!(target: API_TARGET, count, "API tokens reloaded");
        if let Some(server) = &metrics {
            server.set_token_hash(
                loaded
                    .core
                    .metrics
                    .as_ref()
                    .and_then(|m| m.token_hash.clone()),
            );
        }
    })
}

/// The running mesh backend's control, kept alive for the life of the daemon.
pub enum BackendGuard {
    /// The fake backend (nothing to hand over: a successor starts a fresh one).
    Fake(#[allow(dead_code)] FakeControl),
    /// The ircu3 backend (freezes for an upgrade).
    Ircu3(Ircu3Status),
}

impl BackendGuard {
    /// Waits, at most `limit`, for the backend to stop after the core's shutdown; true if it did. The ircu3 member
    /// says goodbye on its links first ([`Ircu3Status::stopped`]); the fake has nothing to wait for.
    pub async fn stopped(&self, limit: std::time::Duration) -> bool {
        match self {
            BackendGuard::Fake(_) => true,
            BackendGuard::Ircu3(status) => status.stopped(limit).await,
        }
    }
}

/// The mesh backend, prepared and not started yet.
pub enum MeshPrep {
    /// The fake backend for this member name and id.
    Fake(String, u32),
    /// The ircu3 backend.
    Ircu3(Box<rustworld_mesh_ircu3::Prepared>),
}

impl MeshPrep {
    /// Starts it fresh.
    pub fn start(self) -> anyhow::Result<(MeshHandle, BackendGuard)> {
        match self {
            MeshPrep::Fake(name, id) => {
                let (mesh, fake) = FakeMesh::new(name, ServerId(id));
                // Linked at once, so the core becomes ready for local testing.
                fake.link();
                Ok((mesh, BackendGuard::Fake(fake)))
            }
            MeshPrep::Ircu3(prepared) => {
                let (mesh, status) = prepared.start();
                Ok((mesh, BackendGuard::Ircu3(status)))
            }
        }
    }
}

/// The manifest of every enabled module whose kind is known and whose file its factory accepts, by instance. A module
/// that cannot be built is left out (loading it reports why).
pub fn module_manifests(
    registry: &Registry,
    loaded: &config::LoadedConfig,
) -> BTreeMap<String, Manifest> {
    loaded
        .modules
        .iter()
        .filter_map(|(entry, table)| {
            let module = registry.get(&entry.kind)?(table).ok()?;
            Some((entry.instance.clone(), module.manifest()))
        })
        .collect()
}

/// Whether each module has a pseudo-user, by instance.
pub fn pseudo_instances(manifests: &BTreeMap<String, Manifest>) -> BTreeMap<String, bool> {
    manifests
        .iter()
        .map(|(instance, m)| {
            (
                instance.clone(),
                matches!(m.presence, Presence::Pseudo { .. }),
            )
        })
        .collect()
}

/// The log channels each module declares, by instance.
pub fn log_channels(manifests: &BTreeMap<String, Manifest>) -> BTreeMap<String, Vec<String>> {
    manifests
        .iter()
        .map(|(instance, m)| {
            let channels = m.log_channels.iter().map(|c| c.channel.clone()).collect();
            (instance.clone(), channels)
        })
        .collect()
}

/// The union of the scopes the enabled modules are granted: what their manifests declare, limited by an old `scopes`
/// key of their entry while it is set.
fn module_scopes(
    loaded: &config::LoadedConfig,
    manifests: &BTreeMap<String, Manifest>,
) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for (entry, _) in &loaded.modules {
        let Some(manifest) = manifests.get(&entry.instance) else {
            continue;
        };
        out.extend(held_scopes(entry, manifest).iter().map(Scope::to_string));
    }
    out
}

/// The scopes a module instance holds: what its manifest declares, limited by an old `scopes` key of its entry while
/// it is set.
pub fn held_scopes(entry: &config::ModuleEntry, manifest: &Manifest) -> BTreeSet<Scope> {
    manifest
        .scopes
        .iter()
        .copied()
        .filter(|scope| {
            entry
                .scopes
                .as_ref()
                .is_none_or(|listed| listed.iter().any(|name| name == scope.as_str()))
        })
        .collect()
}

/// Prepares the backend chosen by `[member].backend`. `base_dir` is the directory of `rustworld.toml` (relative
/// `[member]` paths resolve against it), `module_scopes` the enabled modules' scopes (the ircu3 backend warns about
/// those its grant lacks), `allow_fake` the value of `RUSTWORLD_ALLOW_FAKE`. With `bootstrap` a member that joins from a
/// seed and has no network cache yet fetches the network config first, telling `bootstrap` (see [`prepare`]).
pub(crate) async fn prepare_mesh(
    member: &MemberConfig,
    base_dir: &Path,
    module_scopes: BTreeSet<String>,
    allow_fake: Option<&str>,
    bootstrap: Option<SeedWait<'_>>,
) -> anyhow::Result<MeshPrep> {
    match member.backend {
        Backend::Fake => {
            anyhow::ensure!(
                allow_fake == Some("1"),
                r#"backend "fake" requires {ALLOW_FAKE_ENV}=1"#
            );
            tracing::warn!(target: "rustworld::mesh", "using the fake mesh backend (tests and development only)");
            Ok(MeshPrep::Fake(member.name.clone(), member.id))
        }
        Backend::Ircu3 => {
            let opts = StartOptions {
                module_scopes,
                ..StartOptions::default()
            };
            let prepared = match bootstrap {
                Some(wait) => Ircu3Mesh::prepare_or_bootstrap(member, base_dir, opts, wait).await,
                None => Ircu3Mesh::prepare(member, base_dir, opts),
            }
            .context(r#"cannot start the "ircu3" mesh backend"#)?;
            Ok(MeshPrep::Ircu3(Box::new(prepared)))
        }
    }
}

/// The audit log on the `[audit]` pool and its writer, or `None` without `[audit]`. A pool that cannot be used (its URL
/// is invalid) is logged at ERROR; audit records are then only logged.
fn start_audit(
    cfg: Option<&AuditConfig>,
    db: Option<&DbRegistry>,
) -> Option<(AuditLog, AuditWriter)> {
    let cfg = cfg?;
    match db.and_then(|db| db.get(&cfg.database)) {
        Some(pool) => {
            tracing::info!(target: TARGET, database = %cfg.database, "audit log enabled");
            Some(AuditLog::start(pool))
        }
        None => {
            tracing::error!(target: TARGET, database = %cfg.database, "audit database unusable; audit records are only logged");
            None
        }
    }
}

fn db_configs(dbs: &BTreeMap<String, DatabaseConfig>) -> BTreeMap<String, DbConfig> {
    dbs.iter()
        .map(|(name, d)| {
            (
                name.clone(),
                DbConfig {
                    url: d.url.clone(),
                    max_connections: d.max_connections,
                    min_connections: d.min_connections,
                    connect_timeout_secs: d.connect_timeout_secs,
                },
            )
        })
        .collect()
}

fn api_settings(api: &ApiConfig) -> ApiSettings {
    ApiSettings {
        bind: api.bind.clone(),
        tls_cert: api.tls_cert.clone(),
        tls_key: api.tls_key.clone(),
        tokens: token_specs(&api.token),
    }
}

fn token_specs(tokens: &[ApiToken]) -> Vec<TokenSpec> {
    tokens
        .iter()
        .map(|t| TokenSpec {
            name: t.name.clone(),
            hash: t.hash.clone(),
            modules: t.modules.clone(),
            access: match t.access {
                Access::Read => TokenAccess::Read,
                Access::Write => TokenAccess::Write,
            },
        })
        .collect()
}

/// Mounts module routes on the API server.
struct ApiRoutes(ApiServer);

impl RouteRegistrar for ApiRoutes {
    fn mount(&self, instance: &str, router: axum::Router) {
        self.0.mount(instance, router);
    }

    fn unmount(&self, instance: &str) {
        self.0.unmount(instance);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn member(backend: Backend) -> MemberConfig {
        MemberConfig {
            name: "rw.test".into(),
            id: 7,
            cert: "c".into(),
            key: "k".into(),
            network_config: Some("n".into()),
            network_cache: None,
            seed: Vec::new(),
            allow_unreleased_rules: false,
            backend,
            network_admin_key: None,
            max_rules_version: None,
            channel_service: None,
            peer: Vec::new(),
        }
    }

    async fn start(
        member: &MemberConfig,
        allow_fake: Option<&str>,
    ) -> anyhow::Result<(MeshHandle, BackendGuard)> {
        prepare_mesh(member, Path::new("."), BTreeSet::new(), allow_fake, None)
            .await?
            .start()
    }

    #[tokio::test]
    async fn fake_backend_needs_the_env_var_set_to_1() {
        for value in [None, Some("0"), Some("yes")] {
            let err = start(&member(Backend::Fake), value).await.err().unwrap();
            assert_eq!(
                err.to_string(),
                r#"backend "fake" requires RUSTWORLD_ALLOW_FAKE=1"#
            );
        }
        let (mesh, _guard) = start(&member(Backend::Fake), Some("1")).await.unwrap();
        assert_eq!(mesh.member_name, "rw.test");
        assert_eq!(mesh.member_id, ServerId(7));
    }

    #[tokio::test]
    async fn ircu3_backend_reports_a_missing_network_config_by_path() {
        let dir = std::env::temp_dir().join(format!("rw-run-ircu3-{}", std::process::id()));
        let mut tick = || {};
        let wait = SeedWait {
            every: std::time::Duration::from_secs(10),
            tick: &mut tick,
        };
        let err = prepare_mesh(
            &member(Backend::Ircu3),
            &dir,
            BTreeSet::new(),
            None,
            Some(wait),
        )
        .await
        .err()
        .unwrap();
        let text = format!("{err:#}");
        assert!(
            text.contains(r#"cannot start the "ircu3" mesh backend"#),
            "{text}"
        );
        assert!(
            text.contains(&dir.join("n").display().to_string()),
            "{text}"
        );
    }

    #[test]
    fn tokens_and_databases_convert() {
        let tokens = token_specs(&[ApiToken {
            name: "ops".into(),
            hash: "h".into(),
            modules: vec!["core".into()],
            access: Access::Write,
        }]);
        assert_eq!(
            tokens,
            [TokenSpec {
                name: "ops".into(),
                hash: "h".into(),
                modules: vec!["core".into()],
                access: TokenAccess::Write,
            }]
        );
        let dbs = db_configs(&BTreeMap::from([(
            "cs".to_owned(),
            DatabaseConfig {
                url: "postgres://x".into(),
                max_connections: 3,
                min_connections: 2,
                connect_timeout_secs: 9,
            },
        )]));
        assert_eq!(
            dbs["cs"],
            DbConfig {
                url: "postgres://x".into(),
                max_connections: 3,
                min_connections: 2,
                connect_timeout_secs: 9,
            }
        );
    }

    #[test]
    fn logging_config_is_parsed_and_validated() {
        let raw: toml::Table = toml::from_str("default = \"debug\"").unwrap();
        assert_eq!(parse_log_config(&raw).unwrap().default, "debug");
        let raw: toml::Table = toml::from_str("default = \"loud\"").unwrap();
        assert!(format!("{:#}", parse_log_config(&raw).unwrap_err()).contains("loud"));
        let raw: toml::Table = toml::from_str("bogus = 1").unwrap();
        assert!(format!("{:#}", parse_log_config(&raw).unwrap_err()).contains("bogus"));
    }

    #[test]
    fn plain_http_off_loopback_is_warned() {
        let warning = |bind: &str| plain_http_warning(bind, false);
        assert_eq!(warning("127.0.0.1:8095"), None);
        assert_eq!(warning("[::1]:8095"), None);
        assert_eq!(
            warning("0.0.0.0:8095").as_deref(),
            Some(
                "API serving plain HTTP on a non-loopback address 0.0.0.0:8095; bearer tokens travel in cleartext"
            )
        );
        assert!(warning("10.1.2.3:80").is_some());
        assert!(warning("[::]:8095").is_some());
        // Not a socket address (a host name): warned, as it may well resolve off loopback.
        assert!(warning("localhost:8095").is_some());
        // TLS: never warned.
        assert_eq!(plain_http_warning("0.0.0.0:8095", true), None);
    }

    #[tokio::test]
    async fn a_metrics_listener_that_ends_with_an_error_is_reported() {
        assert_eq!(metrics_end_error(Ok(Ok(()))), None);
        let failed = metrics_end_error(Ok(Err(std::io::Error::other("accept failed"))));
        assert_eq!(
            failed.as_deref(),
            Some("metrics listener stopped: accept failed")
        );
        let panicked = tokio::spawn(async { panic!("boom") })
            .await
            .map(|()| Ok(()));
        let text = metrics_end_error(panicked).unwrap();
        assert!(text.starts_with("metrics listener task failed: "), "{text}");
    }

    #[test]
    fn logging_parse_errors_carry_no_source_text() {
        let raw: toml::Table = toml::from_str("default = [\"s3cr3t\"]").unwrap();
        let text = format!("{:#}", parse_log_config(&raw).unwrap_err());
        assert!(text.starts_with("[logging]: "), "{text}");
        assert!(!text.contains('|'), "{text}");
    }
}
