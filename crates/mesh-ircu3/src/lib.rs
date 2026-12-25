//! RustWorld's mesh backend over `ircu3-service`: the member joins an ircu3 mesh as a zero-vote service member.
//!
//! [`Ircu3Mesh::start`] builds ircu3's `ServiceConfig` from `[member]` ([`config`]), spawns the ircu3 runner with the
//! adapter as its host, and returns the core's [`MeshHandle`] plus an [`Ircu3Status`] (the member's grant). The
//! mapping is `docs/ircu3-interface-contract.md`; the workarounds for what ircu3 does not offer yet are one function
//! each in `workarounds.rs`.
//!
//! # Tasks
//!
//! - **The runner** (`ircu3_service::Runner`) owns the `ServiceCore` and the adapter state together (`member.rs`):
//!   ircu3 events reach the adapter in the runner's `on_event`, commands through `RunnerHandle::call`. Neither ever
//!   awaits: updates go through the outbox (`outbox.rs`, the fake mesh's coalescing discipline). Live events are on:
//!   every change of ircu3's live state becomes a `Live` update (batched per runner drain, scheduled clones of the
//!   state at least 25 ms apart; an update that must follow the changes flushes them at once).
//! - **The driver** reads the core's commands, turns each into one `call`, sends the 1 s tick (outcome time-outs,
//!   link watch, ready check), and flushes the outbox when the update channel has room again. On `Shutdown` (or the
//!   adapter's own refusal) it stops the runner, delivers what is buffered, and closes the update channel. It quits no
//!   pseudo-user: the core already did.
//!
//! # Hot upgrade
//!
//! [`Ircu3Status::freeze`] stops the runner (its links drop; the hubs see this member unreachable until a runner
//! links again) and freezes ircu3's `ServiceCore` into a [`FrozenMember`]: the whole server and node state, the
//! incarnation, the clock and the pending timers. The [`MeshHandle`] channels stay open meanwhile; commands the core
//! sends while frozen wait. Then either:
//!
//! - **the new process** builds its backend from fresh config with [`Ircu3Mesh::prepare`] (the slow part: the network
//!   config and the TLS identity), restores the member with [`Prepared::restore`] (no I/O; a frozen member of another
//!   identity is refused here) and starts its runner with [`Restored::start`], on the frozen member's clock; or
//! - **the old process rolls back** with [`Ircu3Status::resume`]: the member is restored in place on the same
//!   channels, with the adapter's state (submissions awaiting their outcome, open directed messages and checks) kept.
//!   The core is told `Lost` ([`ROLLBACK_RELINK`]) first, since the member has no link until it redials: ircu3 does
//!   not retransmit messages, so one sent before the relink would be lost.
//!
//! Either way the member is the same incarnation, so its pseudo-users stay; it redials its hubs. ircu3 sends `Ready`
//! again at once (the restored node state is ready), but the adapter sends `Linked` and a `Snapshot` only once a hub
//! link is up. The member must link again within the
//! peers' reachability timeout (2 s by default), or the network sees it split off. The adapter's state is not carried
//! to a new process: there the outcomes of submissions in flight at the freeze never arrive.

#![warn(missing_docs)]

mod bounded;
pub mod config;
mod dispatch;
mod driver;
mod mapping;
mod member;
mod outbox;
mod workarounds;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use ircu3_node::config::NodeConfig;
use ircu3_service::runner::Clock;
use ircu3_service::tls::TlsConnector;
use ircu3_service::types::Incarnation;
use ircu3_service::{Connector, Frozen, NetworkCache, ServiceConfig, ServiceCore};
use rustworld_core::config::MemberConfig;
use rustworld_mesh::{MESH_CHANNEL_CAPACITY, MeshHandle, ServerId};
use tokio::sync::{Notify, mpsc, oneshot, watch};

pub use crate::driver::FREEZE_FAILED;
use crate::driver::{Control, Driver, Running};
use crate::member::{Adapter, GrantCell, Member};

const TARGET: &str = "rustworld::mesh";

/// The `Lost` reason after a restore in place: the member is unlinked until it has redialled its hubs.
pub const ROLLBACK_RELINK: &str = "hot upgrade rolled back; relinking";

/// Why the ircu3 backend did not start, freeze or restore. The text names the file or key at fault.
#[derive(Debug, thiserror::Error)]
pub enum Ircu3Error {
    /// `[member]`, the network config or the TLS identity is not usable.
    #[error("{0}")]
    Config(String),
    /// Freezing or restoring the member failed.
    #[error("{0}")]
    Handover(String),
}

/// Options of [`Ircu3Mesh::start_with`].
pub struct StartOptions {
    /// The union of the enabled modules' scopes: the ones the grant lacks are logged at WARN.
    pub module_scopes: BTreeSet<String>,
    /// Opens the mesh links. `None`: TLS 1.3 with the member's `cert` and `key` against the network config's pins.
    /// Tests pass an in-memory connector.
    pub connector: Option<Arc<dyn Connector>>,
    /// Capacity of both `MeshHandle` channels (default `MESH_CHANNEL_CAPACITY`; small values test congestion).
    pub capacity: usize,
}

impl Default for StartOptions {
    fn default() -> Self {
        StartOptions {
            module_scopes: BTreeSet::new(),
            connector: None,
            capacity: MESH_CHANNEL_CAPACITY,
        }
    }
}

/// What the binary can read about the running backend, and its hot-upgrade control. Cheap to clone.
#[derive(Clone)]
pub struct Ircu3Status {
    grant: GrantCell,
    control: mpsc::Sender<Control>,
    /// Turns true once the backend has stopped: the runner returned, its goodbye sent if it left the network.
    done: watch::Receiver<bool>,
}

impl Ircu3Status {
    /// The scope names of the member's grant in the applied network config, once known (at `Ready`).
    pub fn grant_scopes(&self) -> Option<BTreeSet<String>> {
        self.grant.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Waits until the backend has stopped, at most `limit`; true if it did. After the core's shutdown the member
    /// says goodbye on its links before it stops ([`ircu3_service::runner::SHUTDOWN_FLUSH`]): a daemon that exits waits here
    /// first, so its neighbours split it off at once instead of after their stage 2 timer.
    pub async fn stopped(&self, limit: Duration) -> bool {
        let mut done = self.done.clone();
        // A closed channel (the driver task ended without a word) counts as stopped too.
        tokio::time::timeout(limit, done.wait_for(|d| *d))
            .await
            .is_ok()
    }

    /// Freezes the member for a hot upgrade (see the crate docs): the commands the core queued are handed to ircu3
    /// first, then the runner stops (the links drop) and ircu3's `ServiceCore` is frozen. Fails if the member is
    /// frozen already or the backend has stopped. On a failure after the runner stopped the member is gone and the
    /// backend cannot go on: the core is told `Lost` ([`FREEZE_FAILED`]), the commands it sent meanwhile are dropped,
    /// the update channel closes, and [`Self::resume`] fails.
    pub async fn freeze(&self) -> Result<FrozenMember, Ircu3Error> {
        let (reply, rx) = oneshot::channel();
        self.control
            .send(Control::Freeze(reply))
            .await
            .map_err(|_| stopped())?;
        rx.await.map_err(|_| stopped())?
    }

    /// Restores a member frozen by [`Self::freeze`] in place (the old process's rollback): a new runner on the same
    /// channels, on the frozen member's clock, with the adapter's state kept; the commands sent meanwhile follow.
    /// Fails if the member is not frozen or `frozen` cannot be restored (the member then stays frozen).
    pub async fn resume(&self, frozen: FrozenMember) -> Result<(), Ircu3Error> {
        let (reply, rx) = oneshot::channel();
        self.control
            .send(Control::Resume(Box::new(frozen), reply))
            .await
            .map_err(|_| stopped())?;
        rx.await.map_err(|_| stopped())?
    }
}

fn stopped() -> Ircu3Error {
    Ircu3Error::Handover("the ircu3 mesh backend has stopped".into())
}

/// A frozen ircu3 member ([`Ircu3Status::freeze`]): ircu3's own frozen form of the `ServiceCore`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrozenMember(Frozen);

impl FrozenMember {
    /// The frozen member as bytes (ircu3's handover codec), for the new process.
    pub fn to_bytes(&self) -> Result<Vec<u8>, Ircu3Error> {
        self.0
            .to_bytes()
            .map_err(|e| Ircu3Error::Handover(format!("encoding the frozen ircu3 member: {e}")))
    }

    /// Reads bytes written by [`Self::to_bytes`].
    pub fn from_bytes(bytes: &[u8]) -> Result<FrozenMember, Ircu3Error> {
        Frozen::from_bytes(bytes)
            .map(FrozenMember)
            .map_err(|e| Ircu3Error::Handover(format!("decoding the frozen ircu3 member: {e}")))
    }

    /// The wall time of the freeze, in ms since the Unix epoch.
    pub fn frozen_at_unix_ms(&self) -> u64 {
        self.0.wall_ms()
    }
}

/// The ircu3 backend's constructor.
pub struct Ircu3Mesh;

impl Ircu3Mesh {
    /// Starts the backend for `[member]`; relative paths resolve against `base_dir`, the directory of
    /// `rustworld.toml`. Must be called within a tokio runtime (it spawns the runner and the driver).
    pub fn start(
        cfg: &MemberConfig,
        base_dir: &Path,
    ) -> Result<(MeshHandle, Ircu3Status), Ircu3Error> {
        Self::start_with(cfg, base_dir, StartOptions::default())
    }

    /// [`Ircu3Mesh::start`] with options.
    pub fn start_with(
        cfg: &MemberConfig,
        base_dir: &Path,
        opts: StartOptions,
    ) -> Result<(MeshHandle, Ircu3Status), Ircu3Error> {
        Ok(Self::prepare(cfg, base_dir, opts)?.start())
    }

    /// Everything [`Ircu3Mesh::start_with`] does before it starts the member: the service config from `[member]` and
    /// the network config (the copied file, or the network cache of a member that joins from a seed), and the TLS
    /// connector. No I/O beyond reading those files; nothing is spawned, no seed is contacted: a member that joins from
    /// a seed and has no network cache yet is refused ([`Ircu3Mesh::prepare_or_bootstrap`] fetches it).
    pub fn prepare(
        cfg: &MemberConfig,
        base_dir: &Path,
        opts: StartOptions,
    ) -> Result<Prepared, Ircu3Error> {
        let service = config::service_config(cfg, base_dir)?;
        Self::prepared(cfg, service, opts)
    }

    /// [`Ircu3Mesh::prepare`], after fetching the network config from a seed when the member joins from one and has
    /// no network cache yet ([`config::service_config_or_bootstrap`]): it waits until a seed answers with a verified
    /// config, logging each round and telling `wait`. Drop the future to give up.
    pub async fn prepare_or_bootstrap(
        cfg: &MemberConfig,
        base_dir: &Path,
        opts: StartOptions,
        wait: config::SeedWait<'_>,
    ) -> Result<Prepared, Ircu3Error> {
        let service = config::service_config_or_bootstrap(cfg, base_dir, wait).await?;
        Self::prepared(cfg, service, opts)
    }

    fn prepared(
        cfg: &MemberConfig,
        service: ServiceConfig,
        opts: StartOptions,
    ) -> Result<Prepared, Ircu3Error> {
        let connector: Arc<dyn Connector> = match opts.connector {
            Some(c) => c,
            None => Arc::new(
                TlsConnector::load(&service.node.network, &service.cert, &service.key)
                    .map_err(|e| Ircu3Error::Config(e.to_string()))?,
            ),
        };
        let cache = service.network_cache();
        Ok(Prepared {
            name: cfg.name.clone(),
            id: cfg.id,
            node: service.node,
            peers: service.peers,
            connector,
            cache,
            module_scopes: opts.module_scopes,
            capacity: opts.capacity,
        })
    }
}

/// A backend ready to start ([`Ircu3Mesh::prepare`]): fresh with [`Prepared::start`], or from a frozen member with
/// [`Prepared::restore`].
pub struct Prepared {
    name: String,
    id: u32,
    node: NodeConfig,
    peers: BTreeMap<String, String>,
    connector: Arc<dyn Connector>,
    /// The network cache to keep current, for a member that joins from a seed.
    cache: Option<NetworkCache>,
    module_scopes: BTreeSet<String>,
    capacity: usize,
}

/// The version the services member reports to the network (its `351` reply, `/summary`, `ircu3-admin`).
pub(crate) const MEMBER_VERSION: &str = concat!("rustworld-", env!("CARGO_PKG_VERSION"));

/// Sets [`MEMBER_VERSION`] on a new or restored core, so the network shows RustWorld's version, not ircu3's.
pub(crate) fn set_member_version(core: &mut ServiceCore) {
    if let Err(e) = core.set_version(MEMBER_VERSION) {
        tracing::warn!("the ircu3 member keeps its version: {e}");
    }
}

impl Prepared {
    /// Starts a fresh member (a new incarnation). Must be called within a tokio runtime.
    pub fn start(self) -> (MeshHandle, Ircu3Status) {
        let clock = Clock::new();
        let now = clock.now();
        let mut core = ServiceCore::with_peers(
            self.node.clone(),
            self.peers.clone(),
            Incarnation(now.wall_ms),
            now,
        );
        // The core follows the live state (`Event::StateChanged`); the final history is only a diagnostic.
        core.set_live_events(true);
        set_member_version(&mut core);
        self.spawn(core, clock, false)
    }

    /// Restores a member frozen in another process, on this config (see the crate docs). Nothing runs yet and
    /// nothing touches the network: [`Restored::start`] starts it. A member of another identity (id, name or
    /// network) is refused.
    pub fn restore(self, frozen: FrozenMember) -> Result<Restored, Ircu3Error> {
        let clock = frozen.0.resume_clock();
        let mut core = ServiceCore::restore(frozen.0, self.node.clone(), clock.now())
            .map_err(|e| Ircu3Error::Handover(format!("restoring the ircu3 member: {e}")))?;
        set_member_version(&mut core);
        Ok(Restored {
            prepared: self,
            core,
            clock,
        })
    }

    fn spawn(self, core: ServiceCore, clock: Clock, restored: bool) -> (MeshHandle, Ircu3Status) {
        let (update_tx, update_rx) = mpsc::channel(self.capacity);
        let (command_tx, command_rx) = mpsc::channel(self.capacity);
        let (control_tx, control_rx) = mpsc::channel(1);
        let outbox = Arc::new(outbox::Shared::new(update_tx.clone()));
        let grant: GrantCell = Arc::new(RwLock::new(None));
        let stop = Arc::new(Notify::new());
        let mut adapter = Adapter::new(
            outbox.clone(),
            grant.clone(),
            self.module_scopes,
            stop.clone(),
        );
        if restored {
            adapter = adapter.restored();
        }
        let running = Running::spawn(
            Member::new(core, adapter),
            self.connector.clone(),
            clock,
            self.cache.clone(),
        );
        let driver = Driver::new(
            command_rx,
            outbox,
            self.node,
            self.connector,
            self.cache,
            clock,
            running,
        );
        let (done_tx, done) = watch::channel(false);
        tokio::spawn(async move {
            driver.run(control_rx, update_tx, stop).await;
            let _ = done_tx.send(true);
        });
        tracing::info!(target: TARGET, member = %self.name, id = self.id, "ircu3 mesh backend started");
        (
            MeshHandle {
                updates: update_rx,
                commands: command_tx,
                member_name: self.name,
                member_id: ServerId(self.id),
            },
            Ircu3Status {
                grant,
                control: control_tx,
                done,
            },
        )
    }
}

/// A member restored from a frozen one ([`Prepared::restore`]), not started yet.
pub struct Restored {
    prepared: Prepared,
    core: ServiceCore,
    clock: Clock,
}

impl Restored {
    /// Starts the restored member: its runner redials the hubs. Must be called within a tokio runtime.
    pub fn start(self) -> (MeshHandle, Ircu3Status) {
        self.prepared.spawn(self.core, self.clock, true)
    }
}
