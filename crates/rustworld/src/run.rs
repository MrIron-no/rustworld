//! Daemon startup: load config, start engines, modules and the mesh backend; and the hot upgrade around them.
//!
//! [`run`] wires the library crates together. A fresh start, in order:
//!
//! 1. Install the signal handlers.
//! 2. Load the config and start logging.
//! 3. Register the modules compiled into the binary.
//! 4. Prepare the mesh backend (`[member].backend`: `ircu3`, or `fake` for tests when `RUSTWORLD_ALLOW_FAKE=1`): the
//!    network config and the TLS identity. A member that joins from a seed needs the network cache's directory to
//!    exist and be writable (checked first); with no network cache yet it fetches the network config from a seed,
//!    waiting until one answers; `SIGTERM` or `SIGINT` meanwhile stops the daemon (exit 0).
//! 5. Connect the databases, if any are configured, and start the audit log writer when `[audit]` names one of them
//!    (it runs the audit table migration first, retrying while the database cannot be reached; if the migration fails
//!    permanently it logs an ERROR and audit records are only logged).
//! 6. Create the API server and load its TLS files. It comes before the core because the core mounts module routes
//!    on it, but the core handle does not exist yet, so the server is given a
//!    [`HandleApi`](crate::api_bridge::HandleApi) bridge that is attached afterwards.
//! 7. Start the mesh backend, bind the API's address, start the core, then attach the bridge. Only then is the API
//!    served, so a request never sees a missing core.
//! 8. Start the IRC log sink: when `[logging]` has an IRC target, the logger hands lines to a pump task that calls
//!    [`CoreHandle::post_log_line`]. The core posts them from the named pseudo-user (or the server) and never waits on a full mesh
//!    queue, so logging cannot stall the daemon. The pump ends when the core stops accepting lines.
//! 9. Write the pidfile (`--pidfile`) and tell systemd `READY=1` (when `NOTIFY_SOCKET` is set). While step 4 waits
//!    for a seed, systemd is told why (`STATUS=`) and its start timeout is extended every
//!    [`SEED_WAIT_NOTIFY_EVERY`](process::SEED_WAIT_NOTIFY_EVERY).
//! 10. Wait for a signal, an upgrade request or for the core to stop:
//!
//! - `SIGHUP`: [`CoreHandle::rehash`] (core config, logging, module configs).
//! - `SIGUSR2` or `POST /api/core/upgrade`: a hot upgrade (see the `upgrade` module). A rolled-back upgrade carries
//!   on serving; a committed one ends this process without a shutdown once the successor has started (at most
//!   [`STARTED_WAIT`]) and its API has answered the requests still in flight (at most [`COMMIT_API_GRACE`]). While it
//!   runs, the stops below are still watched: before its commit they call it off (it rolls back), then the daemon
//!   stops; after its commit they are the successor's. One that cannot be rolled back stops the daemon with an error.
//! - `SIGTERM` / `SIGINT`: [`CoreHandle::shutdown`] with reason `"Terminated"`, then return.
//! - The core stopped on its own (a `shutdown` through the API or a module's core control): return.
//! - The core stopped because its last running module failed (a module's pseudo-user nick taken, say): return the
//!   error ([`CoreHandle::stop_error`]), so the daemon exits non-zero and its supervisor restarts it or alerts.
//!
//! [`run`] returns `Ok(())` in the other cases; `main` turns that into exit code 0. A daemon that stops (not one upgraded
//! away) writes its exit status to `<pidfile>.status` ([`status_file`]).
//!
//! A process started by an upgrade (its environment names the control socket, `RUSTWORLD_HANDOVER_FD`) takes over
//! instead: steps 2 to 6 run before it accepts the handover, and step 7 starts the mesh member and the core from the
//! handed-over state, and serves the handed-over API listener, only once the old process has committed.
//!
//! Every rehash the core applies (`SIGHUP`, `ctl rehash` through the API, a module's REHASH) swaps the re-read
//! `[[api.token]]` list into the API server: `run` passes the core a
//! [`Services::on_rehash`](rustworld_core::Services::on_rehash) hook that does it, so there is one rehash path whoever
//! asks for it.
//!
//! The signal handlers are installed first thing, so a signal that arrives while the daemon starts is queued rather
//! than killing the process. On exit the API server shuts down gracefully: it stops accepting connections and lets
//! requests in flight finish (the answer to a `shutdown` request among them), for at most [`SERVER_STOP_WAIT`].

use std::ffi::OsString;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Context;
use rustworld_core::audit::AuditWriter;
use rustworld_core::config;
use rustworld_core::{CoreError, CoreHandle};
use rustworld_log::LogHandle;
use rustworld_mesh_ircu3::config::SeedWait;
use tokio::signal::unix::{Signal, SignalKind, signal};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;

use crate::prepare::{
    BackendGuard, check_modules, log_channels, module_manifests, parse_log_config, prepare,
    pseudo_instances, registry,
};
use crate::upgrade::control::ENV_HANDOVER_FD;
use crate::upgrade::status::{UpgradeRequest, UpgradeStatus, Upgrades};
use crate::upgrade::{self, process};

const TARGET: &str = "rustworld::core";
const API_TARGET: &str = "rustworld::api";
const UPGRADE_TARGET: &str = "rustworld::upgrade";

/// How long `run` waits for the API server to finish its requests in flight once it was told to stop.
const SERVER_STOP_WAIT: Duration = Duration::from_secs(5);

/// How long `run` waits at exit for the mesh backend to say goodbye on its links and stop (ircu3 gives the links
/// 500 ms to carry it).
const MESH_STOP_WAIT: Duration = Duration::from_secs(3);

/// How long `run` lets the audit writer store what is still queued at exit.
const AUDIT_FLUSH_WAIT: Duration = Duration::from_secs(5);

/// How long the old process's API may take, once the successor has started (or the wait for it ended), to answer the
/// requests still in flight: by then mostly `ctl upgrade`'s status polls (the `POST /api/core/upgrade` was answered
/// when the upgrade began).
pub const COMMIT_API_GRACE: Duration = Duration::from_secs(1);

/// How long the old process waits after `Commit` for the successor's `Started` before it exits anyway.
pub const STARTED_WAIT: Duration = Duration::from_secs(5);

/// `rustworld check-config`: loads and validates the core config, every enabled module file and `[logging]`. Each
/// enabled module is built from its file by its kind's factory (which runs no module code beyond parsing the config),
/// so an unknown kind and the module's own config errors are reported too. A member that joins from a seed has its
/// seed keys checked as the ircu3 backend checks them, without contacting a seed, and the network cache's directory
/// checked to exist and be writable (a probe file is created there and removed again); with no network cache yet, a
/// note says it is fetched at start. Each file log sink's directory is checked the same way; a relative sink path
/// is warned, since the daemon resolves it against its working directory.
pub fn check_config(path: &Path) -> anyhow::Result<()> {
    let loaded = config::load(path)?;
    let log_config = parse_log_config(&loaded.core.logging)?;
    let file_sinks = rustworld_log::check::check_file_sinks(&log_config);
    if let Some(e) = file_sinks.error {
        anyhow::bail!("[logging]: {e}");
    }
    let member = &loaded.core.member;
    if member.backend == config::Backend::Ircu3 && member.network_config.is_none() {
        rustworld_mesh_ircu3::config::check_network_cache_dir(member, &loaded.base_dir)?;
        let pending = rustworld_mesh_ircu3::config::pending_bootstrap(member, &loaded.base_dir)?;
        if let Some(cache) = pending {
            eprintln!(
                "note: the network cache {} does not exist yet; the network config is fetched from a [[member.seed]] \
                 when the daemon starts",
                cache.display()
            );
        }
    }
    let registry = registry();
    let manifests = module_manifests(&registry, &loaded);
    let declared = log_channels(&manifests);
    let euid = ircu3_platform::effective_uid();
    for warning in config::warnings(&loaded.core)
        .into_iter()
        .chain(config::log_sink_warnings(&loaded.core, &declared))
        .chain(config::log_override_warnings(&loaded, &declared))
        .chain(config::irc_sink_via_warnings(
            &loaded.core,
            &pseudo_instances(&manifests),
        ))
        .chain(config::file_warnings(&loaded, path, euid))
        .chain(file_sinks.warnings)
    {
        eprintln!("warning: {warning}");
    }
    check_modules(&registry, &loaded)
}

/// How the process was started: what an upgrade runs (the successor gets the same arguments).
#[derive(Debug, Clone)]
pub struct Invocation {
    /// The absolute `argv[0]`, the default `[upgrade] binary`.
    pub argv0: PathBuf,
    /// The arguments after `argv[0]`.
    pub args: Vec<OsString>,
}

impl Invocation {
    /// This process's invocation.
    pub fn current() -> Invocation {
        let cwd = std::env::current_dir().unwrap_or_default();
        let argv0 = std::env::args_os().next().unwrap_or_default();
        Invocation {
            argv0: process::absolute_argv0(Path::new(&argv0), &cwd, || {
                std::env::current_exe().ok()
            }),
            args: std::env::args_os().skip(1).collect(),
        }
    }
}

/// Runs the daemon until a signal stops it, the core stops or an upgrade hands it over. `pidfile` is written once
/// the daemon serves (and rewritten by every successor).
pub async fn run(path: &Path, pidfile: Option<&Path>) -> anyhow::Result<()> {
    // Signal handlers, before anything else: from here on a signal is queued instead of killing the process.
    let signals = Signals::install()?;
    let inv = Invocation::current();
    match std::env::var(ENV_HANDOVER_FD) {
        Ok(fd) => {
            let fd = fd
                .parse()
                .with_context(|| format!("{ENV_HANDOVER_FD}={fd:?}"))?;
            take_over(path, pidfile, fd, signals, inv).await
        }
        Err(_) => fresh(path, pidfile, signals, inv).await,
    }
}

/// A fresh start (see the module docs). A member that joins from a seed and has no network cache yet waits in step 4
/// until a seed answers; `SIGTERM` or `SIGINT` meanwhile stops the daemon.
async fn fresh(
    path: &Path,
    pidfile: Option<&Path>,
    mut signals: Signals,
    inv: Invocation,
) -> anyhow::Result<()> {
    // Under systemd the wait for a seed keeps extending the start timeout, so it is not cut short.
    let mut notice = process::SeedWaitNotice::new(process::notify);
    let mut tick = || notice.tick();
    let wait = SeedWait {
        every: process::SEED_WAIT_NOTIFY_EVERY,
        tick: &mut tick,
    };
    // The only await in `prepare` is the wait for a seed, so dropping it on a signal abandons nothing half done.
    let prepared = tokio::select! {
        prepared = prepare(path, Some(wait)) => Ok(prepared?),
        _ = signals.term.recv() => Err("SIGTERM"),
        _ = signals.int.recv() => Err("SIGINT"),
    };
    let mut prepared = match prepared {
        Ok(prepared) => prepared,
        Err(signal) => {
            tracing::info!(target: TARGET, signal, "stopped while starting");
            if let Some(pidfile) = pidfile {
                write_exit_status(pidfile, true);
            }
            return Ok(());
        }
    };
    let (mesh, backend) = prepared
        .mesh
        .take()
        .context("mesh backend already started")?
        .start()?;
    let listener = rustworld_api::bind(&prepared.settings.bind)?;
    let metrics_listener = prepared
        .metrics_bind()
        .map(rustworld_api::bind)
        .transpose()
        .context("[metrics] bind")?;
    let daemon = prepared
        .launch(
            mesh,
            backend,
            None,
            listener,
            metrics_listener,
            UpgradeStatus::idle(),
        )
        .await?;
    if let Some(path) = pidfile {
        process::write_pidfile(path, std::process::id())
            .with_context(|| format!("{}: cannot write the pidfile", path.display()))?;
    }
    notice.ready();
    daemon.serve(path, pidfile, signals, inv).await
}

/// A start by an upgrade: takes over from the process that started this one (see `upgrade::new`).
async fn take_over(
    path: &Path,
    pidfile: Option<&Path>,
    fd: std::os::fd::RawFd,
    signals: Signals,
    inv: Invocation,
) -> anyhow::Result<()> {
    // Read first thing: the process that offers the handover must be this one's parent.
    let parent = std::os::unix::process::parent_id();
    let chan = upgrade::control::Chan::new(
        upgrade::control::Control::inherited(fd).context("the handover control socket")?,
    );
    let mut taker = upgrade::daemon::Incoming::new(path, pidfile);
    let taken = upgrade::new::take_over(
        &chan,
        &mut taker,
        &upgrade::new::TakeOverTimeouts::default(),
        parent,
        process::predecessor_gone,
    )
    .await?;
    let (prepared, restored) = taker.into_parts()?;
    let (mesh, backend) = restored.mesh.start();
    let daemon = prepared
        .launch(
            mesh,
            backend,
            Some(restored.blob),
            restored.listener,
            restored.metrics_listener,
            UpgradeStatus::idle(),
        )
        .await?;
    let freeze_ms = rustworld_util::time::now_unix_ms().saturating_sub(taken.frozen_at_unix_ms);
    // Milliseconds of a freeze stay far below 2^53, where f64 is exact.
    daemon
        .metrics
        .upgrade()
        .succeeded(freeze_ms as f64 / 1000.0);
    daemon.upgrades.set_status(UpgradeStatus::succeeded(
        taken.id.clone(),
        taken.from_pid,
        freeze_ms,
    ));
    tracing::info!(target: UPGRADE_TARGET, id = %taken.id, from = taken.from_pid, freeze_ms, "upgrade succeeded: serving");
    // The old process exits once it has this (or its wait ends).
    if let Err(e) = upgrade::new::report_started(&chan, Duration::from_secs(1)).await {
        tracing::warn!(target: UPGRADE_TARGET, error = %e, "cannot tell the old process that this one started");
    }
    drop(chan);
    // Past Commit a pidfile that cannot be written must not end the daemon: its directory was checked before Accept.
    if let Some(path) = pidfile
        && let Err(e) = process::write_pidfile(path, std::process::id())
    {
        tracing::warn!(target: UPGRADE_TARGET, pidfile = %path.display(), error = %e, "cannot rewrite the pidfile");
    }
    // The old process already told systemd `MAINPID` (it was the main process then); this repeats it from here.
    process::notify(&format!("MAINPID={}\nREADY=1", std::process::id()));
    daemon.serve(path, pidfile, signals, inv).await
}

/// Writes the exit status of a daemon that stopped (`ok`: 0, else 1) next to `pidfile` ([`status_file`]); a failure
/// is logged.
fn write_exit_status(pidfile: &Path, ok: bool) {
    let code = if ok { "0" } else { "1" };
    let file = status_file(pidfile);
    if let Err(e) = std::fs::write(&file, format!("{code}\n")) {
        tracing::warn!(target: TARGET, file = %file.display(), error = %e, "cannot write the exit status");
    }
}

/// Where a daemon that stopped (not one upgraded away) leaves its exit status: `<pidfile>.status`.
pub fn status_file(pidfile: &Path) -> PathBuf {
    let mut name = pidfile.as_os_str().to_owned();
    name.push(".status");
    PathBuf::from(name)
}

/// The running daemon.
pub struct Daemon {
    /// The core.
    pub core: CoreHandle,
    /// The mesh backend's control.
    pub backend: BackendGuard,
    pub(crate) server: JoinHandle<std::io::Result<()>>,
    pub(crate) stop: Option<oneshot::Sender<()>>,
    /// A duplicate of the API listener, handed over by an upgrade.
    pub api_fd: OwnedFd,
    /// A duplicate of the metrics listener, handed over by an upgrade after the API's.
    pub metrics_fd: Option<OwnedFd>,
    /// The process's metrics.
    pub metrics: rustworld_metrics::Metrics,
    /// Upgrade requests and status.
    pub upgrades: Upgrades,
    pub(crate) requests: mpsc::Receiver<UpgradeRequest>,
    pub(crate) log: LogHandle,
    pub(crate) audit_writer: Option<AuditWriter>,
    /// `[member] name` and `id`.
    pub member: (String, u32),
}

/// How the daemon's loop ended.
enum Ended {
    /// A signal, the core or the API stopped it (with the error to return, if any).
    Stopped(anyhow::Result<()>),
    /// An upgrade committed: the successor runs everything now.
    Upgraded(upgrade::old::Committed),
}

/// What stopped the daemon while an upgrade ran.
enum Interrupt {
    /// `SIGTERM` or `SIGINT`.
    Signal(&'static str),
    /// The core stopped (a module's core control, say).
    CoreStopped,
    /// The API server ended (with the reason).
    ApiFailed(String),
}

impl Interrupt {
    fn reason(&self) -> String {
        match self {
            Interrupt::Signal(s) => (*s).to_owned(),
            Interrupt::CoreStopped => "the core stopped".to_owned(),
            Interrupt::ApiFailed(r) => r.clone(),
        }
    }
}

/// How one upgrade ended.
enum UpgradeEnd {
    /// Rolled back (or never started): this process runs on.
    RolledBack,
    /// Rolled back because the daemon must stop.
    Interrupted(Interrupt),
    /// Committed.
    Committed(upgrade::old::Committed),
    /// The rollback failed: the daemon cannot go on.
    Fatal(anyhow::Error),
}

impl Daemon {
    /// How a core that stopped on its own ends the daemon: with its error when its last running module failed.
    fn core_stop_result(&self) -> anyhow::Result<()> {
        match self.core.stop_error() {
            Some(error) => Err(anyhow::anyhow!(error)),
            None => Ok(()),
        }
    }

    /// Serves until a signal, the core stopping or a committed upgrade; then stops the API and flushes the audit log.
    /// A daemon that stopped (not one upgraded away) leaves its exit status next to the pidfile ([`status_file`]).
    async fn serve(
        mut self,
        path: &Path,
        pidfile: Option<&Path>,
        signals: Signals,
        inv: Invocation,
    ) -> anyhow::Result<()> {
        let ended = self.wait(path, signals, &inv).await;
        let (result, stopped) = match ended {
            Ended::Stopped(result) => {
                stop_server(&mut self.stop, &mut self.server, SERVER_STOP_WAIT).await;
                // The member says goodbye on its links, so the network splits it off at once rather than minutes
                // later; the core has sent the mesh its shutdown by now.
                if !self.backend.stopped(MESH_STOP_WAIT).await {
                    tracing::warn!(target: TARGET, "the mesh backend did not stop within {} ms", MESH_STOP_WAIT.as_millis());
                }
                (result, true)
            }
            Ended::Upgraded(committed) => {
                // The successor accepts on the same listening socket: stop accepting on this one at once, wait for
                // the successor to run, answer what is still in flight, then end the frozen core without a word to
                // the network.
                trigger_stop(&mut self.stop);
                match committed.wait_started(STARTED_WAIT).await {
                    Ok(()) => {
                        tracing::info!(target: UPGRADE_TARGET, pid = committed.pid, "the new process started")
                    }
                    Err(e) => {
                        tracing::warn!(target: UPGRADE_TARGET, pid = committed.pid, error = %e, "no Started from the new process; exiting anyway")
                    }
                }
                stop_server(&mut self.stop, &mut self.server, COMMIT_API_GRACE).await;
                if let Err(e) = self.core.shutdown_frozen().await {
                    tracing::warn!(target: UPGRADE_TARGET, "ending the frozen core: {e}");
                }
                tracing::info!(target: UPGRADE_TARGET, "handed over; exiting");
                (Ok(()), false)
            }
        };
        if let Some(writer) = self.audit_writer.take() {
            writer.shutdown(AUDIT_FLUSH_WAIT).await;
        }
        if stopped && let Some(pidfile) = pidfile {
            write_exit_status(pidfile, result.is_ok());
        }
        drop(self.log);
        result
    }

    /// Waits for a signal, an upgrade request, the core to stop or the API server to fail. SIGTERM and SIGINT stop
    /// the API server at once (requests in flight still finish) while the core shuts down.
    async fn wait(&mut self, path: &Path, signals: Signals, inv: &Invocation) -> Ended {
        let Signals {
            mut hup,
            mut term,
            mut int,
            mut usr2,
        } = signals;
        let mut stopped = self.core.subscribe_shutdown();
        loop {
            let request = tokio::select! {
                _ = hup.recv() => {
                    tracing::info!(target: TARGET, "SIGHUP: rehash");
                    tokio::spawn(rehash(self.core.clone()));
                    continue;
                }
                _ = usr2.recv() => {
                    match self.upgrades.request() {
                        Ok(id) => tracing::info!(target: UPGRADE_TARGET, %id, "SIGUSR2: upgrade requested"),
                        Err(busy) => tracing::warn!(target: UPGRADE_TARGET, "SIGUSR2 ignored: {busy}"),
                    }
                    continue;
                }
                Some(request) = self.requests.recv() => request,
                _ = term.recv() => {
                    trigger_stop(&mut self.stop);
                    return Ended::Stopped(terminate(&self.core, "SIGTERM").await);
                }
                _ = int.recv() => {
                    trigger_stop(&mut self.stop);
                    return Ended::Stopped(terminate(&self.core, "SIGINT").await);
                }
                r = stopped.wait_for(|s| *s) => {
                    if r.is_err() {
                        tracing::warn!(target: TARGET, "core task gone");
                    }
                    tracing::info!(target: TARGET, "core stopped; exiting");
                    return Ended::Stopped(self.core_stop_result());
                }
                r = &mut self.server => {
                    let reason = api_ended(r);
                    // Best effort: the error below is what matters.
                    let _ = self.core.shutdown(&reason).await;
                    return Ended::Stopped(Err(anyhow::anyhow!(reason)));
                }
            };
            let end = self
                .upgrade(path, request, inv, &mut term, &mut int, &mut stopped)
                .await;
            if !matches!(end, UpgradeEnd::Committed(_)) {
                self.metrics.upgrade().failed();
            }
            match end {
                UpgradeEnd::RolledBack => {}
                UpgradeEnd::Committed(committed) => return Ended::Upgraded(committed),
                UpgradeEnd::Fatal(e) => {
                    tracing::error!(target: UPGRADE_TARGET, "the upgrade could not be rolled back: {e:#}");
                    trigger_stop(&mut self.stop);
                    let _ = self.core.shutdown("Upgrade failed").await;
                    return Ended::Stopped(Err(e));
                }
                UpgradeEnd::Interrupted(Interrupt::Signal(signal)) => {
                    trigger_stop(&mut self.stop);
                    return Ended::Stopped(terminate(&self.core, signal).await);
                }
                UpgradeEnd::Interrupted(Interrupt::CoreStopped) => {
                    tracing::info!(target: TARGET, "core stopped; exiting");
                    return Ended::Stopped(self.core_stop_result());
                }
                UpgradeEnd::Interrupted(Interrupt::ApiFailed(reason)) => {
                    let _ = self.core.shutdown(&reason).await;
                    return Ended::Stopped(Err(anyhow::anyhow!(reason)));
                }
            }
        }
    }

    /// Runs one upgrade, still watching for what stops the daemon: `SIGTERM`, `SIGINT`, the core stopping or the API
    /// server ending call the upgrade off until `Commit` (it rolls back, then the daemon stops); after `Commit` they
    /// are left to the successor.
    async fn upgrade(
        &mut self,
        path: &Path,
        request: UpgradeRequest,
        inv: &Invocation,
        term: &mut Signal,
        int: &mut Signal,
        stopped: &mut watch::Receiver<bool>,
    ) -> UpgradeEnd {
        // `[upgrade]` as the config file says now: the binary and the freeze limit may have changed since start.
        let (binary, max_freeze) = match config::load(path) {
            Ok(c) => (
                c.core.upgrade.binary.unwrap_or_else(|| inv.argv0.clone()),
                Duration::from_millis(c.core.upgrade.max_freeze_ms),
            ),
            Err(e) => {
                self.upgrades.failed("spawn", format!("config: {e}"), false);
                tracing::warn!(target: UPGRADE_TARGET, id = %request.id, "upgrade not started: config: {e}");
                return UpgradeEnd::RolledBack;
            }
        };
        tracing::info!(target: UPGRADE_TARGET, id = %request.id, binary = %binary.display(), "upgrade requested");
        self.upgrades.phase("spawn");
        let (child, chan) = match upgrade::old::spawn(&binary, &inv.args) {
            Ok(c) => c,
            Err(e) => {
                tracing::warn!(target: UPGRADE_TARGET, id = %request.id, "upgrade not started: {e:#}");
                self.upgrades.failed("spawn", format!("{e:#}"), false);
                return UpgradeEnd::RolledBack;
            }
        };
        let (cancel, cancelled) = watch::channel(None);
        let mut live = upgrade::daemon::Live::new(
            &self.core,
            &self.backend,
            &self.api_fd,
            self.member.clone(),
        )
        .with_metrics_fd(self.metrics_fd.as_ref());
        let timeouts = upgrade::old::HandOverTimeouts::default();
        let hand_over = upgrade::old::hand_over(
            &mut live,
            chan,
            Box::new(child),
            &request,
            &self.upgrades,
            max_freeze,
            &timeouts,
            cancelled,
        );
        tokio::pin!(hand_over);
        let mut interrupt: Option<Interrupt> = None;
        let outcome = loop {
            let watching = interrupt.is_none();
            let caught = tokio::select! {
                outcome = &mut hand_over => break outcome,
                _ = term.recv(), if watching => Interrupt::Signal("SIGTERM"),
                _ = int.recv(), if watching => Interrupt::Signal("SIGINT"),
                _ = stopped.wait_for(|s| *s), if watching => Interrupt::CoreStopped,
                r = &mut self.server, if watching => Interrupt::ApiFailed(api_ended(r)),
            };
            tracing::warn!(target: UPGRADE_TARGET, id = %request.id, reason = %caught.reason(), "calling the upgrade off: the daemon stops");
            cancel.send_replace(Some(caught.reason()));
            interrupt = Some(caught);
        };
        match (outcome, interrupt) {
            (Ok(upgrade::old::HandOver::Committed(committed)), interrupt) => {
                if let Some(i) = interrupt {
                    tracing::info!(target: UPGRADE_TARGET, reason = %i.reason(), "committed before it could be called off: the new process stops it now");
                }
                // Still the main process: tell systemd which one is now, before exiting.
                process::notify(&format!("MAINPID={}", committed.pid));
                tracing::info!(target: UPGRADE_TARGET, id = %request.id, successor = committed.pid, "the new process serves; this one ends");
                UpgradeEnd::Committed(committed)
            }
            (Ok(upgrade::old::HandOver::RolledBack), Some(i)) => UpgradeEnd::Interrupted(i),
            (Ok(upgrade::old::HandOver::RolledBack), None) => UpgradeEnd::RolledBack,
            (Err(e), _) => UpgradeEnd::Fatal(e),
        }
    }
}

/// Logs the end of the API server task and returns it as a reason.
fn api_ended(r: Result<std::io::Result<()>, tokio::task::JoinError>) -> String {
    let reason = match r {
        Ok(Ok(())) => "API server stopped".to_owned(),
        Ok(Err(e)) => format!("API server failed: {e}"),
        Err(e) => format!("API server task failed: {e}"),
    };
    tracing::error!(target: API_TARGET, "{reason}");
    reason
}

/// The daemon's signal streams, created before anything else starts.
struct Signals {
    hup: Signal,
    term: Signal,
    int: Signal,
    usr2: Signal,
}

impl Signals {
    /// Creates the four signal streams. Fails if the OS refuses a handler.
    fn install() -> anyhow::Result<Signals> {
        Ok(Signals {
            hup: signal(SignalKind::hangup()).context("SIGHUP handler")?,
            term: signal(SignalKind::terminate()).context("SIGTERM handler")?,
            int: signal(SignalKind::interrupt()).context("SIGINT handler")?,
            usr2: signal(SignalKind::user_defined2()).context("SIGUSR2 handler")?,
        })
    }
}

/// Tells the API server to shut down gracefully (once; later calls do nothing).
fn trigger_stop(stop: &mut Option<oneshot::Sender<()>>) {
    if let Some(tx) = stop.take() {
        let _ = tx.send(());
    }
}

/// Shuts the API server down gracefully and waits for it at most `grace`; aborts it after that.
async fn stop_server(
    stop: &mut Option<oneshot::Sender<()>>,
    server: &mut JoinHandle<std::io::Result<()>>,
    grace: Duration,
) {
    trigger_stop(stop);
    // A finished server was already reported by `wait` (and its handle must not be polled again).
    if server.is_finished() {
        return;
    }
    match tokio::time::timeout(grace, &mut *server).await {
        Ok(Ok(Ok(()))) => tracing::info!(target: API_TARGET, "API server stopped"),
        Ok(Ok(Err(e))) => {
            tracing::warn!(target: API_TARGET, "API server failed while stopping: {e}")
        }
        Ok(Err(e)) => {
            tracing::warn!(target: API_TARGET, "API server task failed while stopping: {e}")
        }
        Err(_) => {
            tracing::warn!(target: API_TARGET, "API server did not stop within {} ms; aborting", grace.as_millis());
            server.abort();
        }
    }
}

/// Shuts the core down with reason `"Terminated"`; an already stopped core counts as success.
async fn terminate(core: &CoreHandle, signal: &str) -> anyhow::Result<()> {
    tracing::info!(target: TARGET, "{signal}: shutting down");
    match core.shutdown("Terminated").await {
        Ok(()) | Err(CoreError::Stopped) => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// `SIGHUP`: rehash the core (the API tokens follow through `token_reloader` (in `prepare`)).
async fn rehash(core: CoreHandle) {
    match core.rehash().await {
        Ok(()) => tracing::info!(target: TARGET, "rehash done"),
        Err(e) => tracing::warn!(target: TARGET, "rehash: {e}"),
    }
}
