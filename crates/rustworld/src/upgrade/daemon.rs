//! The running daemon behind both sides of the protocol: [`Live`] freezes and rolls back the old process's core and
//! mesh member, [`Incoming`] prepares and restores the new process's.

use std::future::Future;
use std::net::SocketAddr;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rustworld_core::handover::CoreHandoverBlob;
use rustworld_core::{CoreError, CoreHandle};
use rustworld_mesh::MeshHandle;
use rustworld_mesh_ircu3::{FrozenMember, Ircu3Status};
use tokio::time::Instant;

use super::control::Offer;
use super::new::Taker;
use super::old::{FrozenDaemon, RunningDaemon};
use super::state::{HandoverState, STATE_FORMAT};
use crate::prepare::{self, BackendGuard, MeshPrep, Prepared};

const TARGET: &str = "rustworld::upgrade";

/// The mesh member an upgrade freezes: the ircu3 one ([`Ircu3Status`]); the fake backend has none.
pub trait MeshMember: Sync {
    /// The frozen member.
    type Frozen: Send;

    /// Stops the member and freezes it. A failure leaves no member to go on with (see [`Ircu3Status::freeze`]).
    fn freeze(&self) -> impl Future<Output = Result<Self::Frozen, String>> + Send;

    /// The frozen member as bytes, for the new process.
    fn encode(frozen: &Self::Frozen) -> Result<Vec<u8>, String>;

    /// Restores the frozen member in place (a rollback).
    fn resume(&self, frozen: Self::Frozen) -> impl Future<Output = Result<(), String>> + Send;
}

impl MeshMember for Ircu3Status {
    type Frozen = FrozenMember;

    async fn freeze(&self) -> Result<FrozenMember, String> {
        Ircu3Status::freeze(self).await.map_err(|e| e.to_string())
    }

    fn encode(frozen: &FrozenMember) -> Result<Vec<u8>, String> {
        frozen.to_bytes().map_err(|e| e.to_string())
    }

    async fn resume(&self, frozen: FrozenMember) -> Result<(), String> {
        Ircu3Status::resume(self, frozen)
            .await
            .map_err(|e| e.to_string())
    }
}

/// The core an upgrade freezes: [`CoreHandle`].
pub trait FreezableCore: Sync {
    /// [`CoreHandle::freeze`].
    fn freeze(&self) -> impl Future<Output = Result<CoreHandoverBlob, CoreError>> + Send;

    /// [`CoreHandle::thaw`].
    fn thaw(&self) -> impl Future<Output = Result<(), CoreError>> + Send;
}

impl FreezableCore for CoreHandle {
    fn freeze(&self) -> impl Future<Output = Result<CoreHandoverBlob, CoreError>> + Send {
        CoreHandle::freeze(self)
    }

    fn thaw(&self) -> impl Future<Output = Result<(), CoreError>> + Send {
        CoreHandle::thaw(self)
    }
}

/// The old process's running daemon, for one upgrade: remembers what it froze, so a rollback undoes exactly that.
pub struct Live<'a, M: MeshMember = Ircu3Status, C: FreezableCore = CoreHandle> {
    core: &'a C,
    mesh: Option<&'a M>,
    api_fd: &'a OwnedFd,
    /// The metrics listener, handed over after the API's when `[metrics]` is configured.
    metrics_fd: Option<&'a OwnedFd>,
    member: (String, u32),
    /// The core was asked to freeze (it may be frozen even when the request timed out).
    core_frozen: bool,
    /// The frozen mesh member, for the rollback.
    mesh_frozen: Option<M::Frozen>,
    /// The mesh member did not freeze (an error or past the budget): it is gone or in an unknown state, and the
    /// rollback fails.
    mesh_lost: Option<String>,
}

impl<'a> Live<'a> {
    /// The daemon's core, its mesh member (none with the fake backend), a duplicate of its API listener and
    /// `[member] name` and `id`; nothing frozen yet.
    pub fn new(
        core: &'a CoreHandle,
        backend: &'a BackendGuard,
        api_fd: &'a OwnedFd,
        member: (String, u32),
    ) -> Live<'a> {
        let mesh = match backend {
            BackendGuard::Fake(_) => None,
            BackendGuard::Ircu3(status) => Some(status),
        };
        Live::with_mesh(core, mesh, api_fd, member)
    }
}

impl<'a, M: MeshMember, C: FreezableCore> Live<'a, M, C> {
    /// Hands `metrics_fd` (the metrics listener) over too, after the API listener.
    pub fn with_metrics_fd(mut self, metrics_fd: Option<&'a OwnedFd>) -> Live<'a, M, C> {
        self.metrics_fd = metrics_fd;
        self
    }

    /// [`Live::new`] on any core and mesh member.
    pub fn with_mesh(
        core: &'a C,
        mesh: Option<&'a M>,
        api_fd: &'a OwnedFd,
        member: (String, u32),
    ) -> Live<'a, M, C> {
        Live {
            core,
            mesh,
            api_fd,
            metrics_fd: None,
            member,
            core_frozen: false,
            mesh_frozen: None,
            mesh_lost: None,
        }
    }
}

impl<M: MeshMember, C: FreezableCore> RunningDaemon for Live<'_, M, C> {
    fn member(&self) -> (String, u32) {
        self.member.clone()
    }

    async fn freeze(&mut self, budget: Duration) -> Result<FrozenDaemon, String> {
        let started = Instant::now();
        let frozen_at_unix_ms = rustworld_util::time::now_unix_ms();
        // The core first, so the modules stop acting; a freeze past the budget is thawed by the rollback.
        let blob = match tokio::time::timeout(budget, self.core.freeze()).await {
            Ok(Ok(blob)) => {
                self.core_frozen = true;
                blob
            }
            Ok(Err(e)) => return Err(format!("the core did not freeze: {e}")),
            Err(_) => {
                self.core_frozen = true;
                return Err(format!(
                    "the core did not freeze within max_freeze_ms ({} ms)",
                    budget.as_millis()
                ));
            }
        };
        let core = rustworld_core::handover::encode(&blob).map_err(|e| e.to_string())?;
        // Then the mesh member, within what is left of the budget: its runner stops (the links drop) and ircu3
        // freezes it. A member that did not freeze is gone or in an unknown state (one frozen behind a time-out
        // cannot be taken back): the daemon cannot go on.
        let mesh = match self.mesh {
            None => None,
            Some(mesh) => {
                let left = budget.saturating_sub(started.elapsed());
                let frozen = match tokio::time::timeout(left, mesh.freeze()).await {
                    Ok(Ok(frozen)) => frozen,
                    Ok(Err(e)) => {
                        let error = format!("the mesh member did not freeze: {e}");
                        self.mesh_lost = Some(error.clone());
                        return Err(error);
                    }
                    Err(_) => {
                        let error = format!(
                            "the mesh member did not freeze within max_freeze_ms ({} ms); its state is unknown",
                            budget.as_millis()
                        );
                        self.mesh_lost = Some(error.clone());
                        return Err(error);
                    }
                };
                let bytes = M::encode(&frozen);
                self.mesh_frozen = Some(frozen);
                Some(bytes?)
            }
        };
        let blob = HandoverState {
            format: STATE_FORMAT,
            core,
            mesh,
        }
        .encode()
        .map_err(|e| e.to_string())?;
        let api = self
            .api_fd
            .try_clone()
            .map_err(|e| format!("duplicating the API listener: {e}"))?;
        let mut fds = vec![api];
        if let Some(fd) = self.metrics_fd {
            fds.push(
                fd.try_clone()
                    .map_err(|e| format!("duplicating the metrics listener: {e}"))?,
            );
        }
        tracing::info!(
            target: TARGET,
            elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            bytes = blob.len(),
            "core and mesh member frozen"
        );
        Ok(FrozenDaemon {
            blob,
            fds,
            frozen_at_unix_ms,
        })
    }

    async fn rollback(&mut self) -> anyhow::Result<()> {
        if let Some(lost) = &self.mesh_lost {
            anyhow::bail!("the mesh member cannot be restored: {lost}");
        }
        if let (Some(frozen), Some(mesh)) = (self.mesh_frozen.take(), self.mesh) {
            mesh.resume(frozen)
                .await
                .map_err(|e| anyhow::anyhow!("restoring the mesh member: {e}"))?;
        }
        if std::mem::take(&mut self.core_frozen) {
            match self.core.thaw().await {
                // Not frozen: the freeze request never reached it. Stopped: something stopped it meanwhile (the
                // daemon then stops too).
                Ok(()) | Err(CoreError::NotFrozen) | Err(CoreError::Stopped) => {}
                Err(e) => anyhow::bail!("thawing the core: {e}"),
            }
        }
        tracing::info!(target: TARGET, "rolled back: the core and the mesh member run on in this process");
        Ok(())
    }
}

/// The new process's daemon while it takes over.
pub struct Incoming {
    path: PathBuf,
    pidfile: Option<PathBuf>,
    prepared: Option<Prepared>,
    restored: Option<Restored>,
}

/// What the successor restored from the handed-over state, not started yet.
pub struct Restored {
    /// The core's blob.
    pub blob: CoreHandoverBlob,
    /// The mesh member.
    pub mesh: RestoredMesh,
    /// The API listener (handed over, or bound anew when `[api] bind` changed).
    pub listener: std::net::TcpListener,
    /// The metrics listener when `[metrics]` is configured (handed over, or bound anew when there was none or
    /// `[metrics] bind` changed).
    pub metrics_listener: Option<std::net::TcpListener>,
}

/// The restored mesh backend.
pub enum RestoredMesh {
    /// The fake backend: nothing was carried, a fresh one starts (member name and id).
    Fake(String, u32),
    /// The ircu3 member, restored from its frozen form.
    Ircu3(Box<rustworld_mesh_ircu3::Restored>),
}

impl RestoredMesh {
    /// Starts it: the ircu3 member redials its hubs.
    pub fn start(self) -> (MeshHandle, BackendGuard) {
        match self {
            RestoredMesh::Fake(name, id) => {
                let (mesh, fake) =
                    rustworld_mesh::fake::FakeMesh::new(name, rustworld_mesh::ServerId(id));
                fake.link();
                (mesh, BackendGuard::Fake(fake))
            }
            RestoredMesh::Ircu3(restored) => {
                let (mesh, status) = restored.start();
                (mesh, BackendGuard::Ircu3(status))
            }
        }
    }
}

impl Incoming {
    /// A successor for the config at `path`, writing `pidfile` once it serves.
    pub fn new(path: &Path, pidfile: Option<&Path>) -> Incoming {
        Incoming {
            path: path.to_path_buf(),
            pidfile: pidfile.map(Path::to_path_buf),
            prepared: None,
            restored: None,
        }
    }

    /// What it prepared and restored, once both happened.
    pub fn into_parts(self) -> anyhow::Result<(Prepared, Restored)> {
        match (self.prepared, self.restored) {
            (Some(p), Some(r)) => Ok((p, r)),
            _ => anyhow::bail!("taken over without a prepared and restored daemon"),
        }
    }
}

impl Taker for Incoming {
    async fn prepare(&mut self, offer: &Offer) -> Result<(), String> {
        // A successor never fetches the network config from a seed: the process it takes over from keeps the network
        // cache of a member that joins from one.
        let prepared = prepare::prepare(&self.path, None)
            .await
            .map_err(|e| format!("{e:#}"))?;
        let member = &prepared.loaded.core.member;
        if (member.name.as_str(), member.id) != (offer.member.as_str(), offer.member_id) {
            return Err(format!(
                "{}: [member] is {} (id {}), the running process is {} (id {})",
                self.path.display(),
                member.name,
                member.id,
                offer.member,
                offer.member_id
            ));
        }
        prepared.check_modules().map_err(|e| format!("{e:#}"))?;
        // The pidfile is rewritten only after Commit, when a failure can no longer decline: its directory must take
        // it now.
        if let Some(pidfile) = &self.pidfile {
            super::process::check_pidfile_dir(pidfile)?;
        }
        self.prepared = Some(prepared);
        Ok(())
    }

    fn restore(&mut self, state: HandoverState, fds: Vec<OwnedFd>) -> Result<(), String> {
        let prepared = self
            .prepared
            .as_mut()
            .ok_or("the state came before the config was prepared")?;
        let blob = rustworld_core::handover::decode(&state.core).map_err(|e| e.to_string())?;
        let mesh = match (prepared.mesh.take(), state.mesh) {
            (Some(MeshPrep::Ircu3(prep)), Some(bytes)) => {
                let frozen = FrozenMember::from_bytes(&bytes).map_err(|e| e.to_string())?;
                RestoredMesh::Ircu3(Box::new(prep.restore(frozen).map_err(|e| e.to_string())?))
            }
            (Some(MeshPrep::Fake(name, id)), None) => RestoredMesh::Fake(name, id),
            (Some(MeshPrep::Ircu3(_)), None) => {
                return Err(
                    "the running process uses the fake mesh backend, this config the ircu3 one"
                        .into(),
                );
            }
            (Some(MeshPrep::Fake(..)), Some(_)) => {
                return Err(
                    "the running process uses the ircu3 mesh backend, this config the fake one"
                        .into(),
                );
            }
            (None, _) => return Err("the state came twice".into()),
        };
        // The API listener first, then the metrics listener if the old process had one.
        let mut fds = fds.into_iter();
        let listener = match fds.next() {
            Some(fd) => adopt_listener(fd, &prepared.settings.bind)?,
            None => rustworld_api::bind(&prepared.settings.bind).map_err(|e| e.to_string())?,
        };
        let metrics_listener = match (prepared.metrics_bind(), fds.next()) {
            (Some(bind), Some(fd)) => Some(adopt(fd, bind, "metrics")?),
            (Some(bind), None) => Some(rustworld_api::bind(bind).map_err(|e| e.to_string())?),
            // `[metrics]` was removed: the handed-over listener closes here.
            (None, _) => None,
        };
        self.restored = Some(Restored {
            blob,
            mesh,
            listener,
            metrics_listener,
        });
        Ok(())
    }
}

/// The handed-over API listener; when `[api] bind` names another address now, that one is bound instead. A `bind`
/// that is not a socket address (a host name) cannot be compared: the handed-over listener is kept, with a WARN.
pub(crate) fn adopt_listener(fd: OwnedFd, bind: &str) -> Result<std::net::TcpListener, String> {
    adopt(fd, bind, "api")
}

/// [`adopt_listener`] for the listener of config section `[section]` (`api` or `metrics`).
pub(crate) fn adopt(
    fd: OwnedFd,
    bind: &str,
    section: &str,
) -> Result<std::net::TcpListener, String> {
    let listener = std::net::TcpListener::from(fd);
    let have = listener
        .local_addr()
        .map_err(|e| format!("the handed-over [{section}] listener: {e}"))?;
    match bind.parse::<SocketAddr>() {
        Ok(want) if want != have => {
            tracing::info!(target: TARGET, from = %have, to = %want, "[{section}] bind changed: binding the new address");
            drop(listener);
            rustworld_api::bind(bind).map_err(|e| e.to_string())
        }
        Ok(_) => Ok(listener),
        Err(_) => {
            tracing::warn!(
                target: TARGET,
                bind,
                listener = %have,
                "[{section}] bind is not a socket address and cannot be compared with the handed-over listener; \
                 keeping the listener (restart to bind a changed address)"
            );
            Ok(listener)
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::api_bridge::tests::start_core;

    /// A mesh member that freezes (to `42`), fails or never answers.
    #[derive(Default)]
    struct FakeMember {
        fail: bool,
        hang: bool,
        resumes: AtomicUsize,
    }

    impl MeshMember for FakeMember {
        type Frozen = u32;

        async fn freeze(&self) -> Result<u32, String> {
            if self.hang {
                std::future::pending::<()>().await;
            }
            if self.fail {
                return Err("the ircu3 runner failed while stopping".into());
            }
            Ok(42)
        }

        fn encode(frozen: &u32) -> Result<Vec<u8>, String> {
            Ok(frozen.to_be_bytes().to_vec())
        }

        async fn resume(&self, frozen: u32) -> Result<(), String> {
            assert_eq!(frozen, 42);
            self.resumes.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    /// The core, but its freeze answers `delay` late (the core itself is frozen at once).
    struct SlowCore {
        core: CoreHandle,
        delay: Duration,
    }

    impl FreezableCore for SlowCore {
        async fn freeze(&self) -> Result<CoreHandoverBlob, CoreError> {
            let blob = self.core.freeze().await;
            tokio::time::sleep(self.delay).await;
            blob
        }

        async fn thaw(&self) -> Result<(), CoreError> {
            self.core.thaw().await
        }
    }

    /// Whether the core is frozen: a frozen one refuses `unload`.
    async fn is_frozen(core: &CoreHandle) -> bool {
        matches!(core.unload("nope").await, Err(CoreError::Frozen))
    }

    fn api_fd() -> OwnedFd {
        OwnedFd::from(std::net::TcpListener::bind("127.0.0.1:0").unwrap())
    }

    fn member() -> (String, u32) {
        ("rw.test".into(), 7)
    }

    #[tokio::test]
    async fn a_mesh_member_that_does_not_freeze_is_fatal() {
        let (core, _backend) = start_core();
        let mesh = FakeMember {
            fail: true,
            ..FakeMember::default()
        };
        let fd = api_fd();
        let mut live = Live::with_mesh(&core, Some(&mesh), &fd, member());
        let e = live.freeze(Duration::from_secs(5)).await.err().unwrap();
        assert_eq!(
            e,
            "the mesh member did not freeze: the ircu3 runner failed while stopping"
        );
        assert!(live.core_frozen && live.mesh_frozen.is_none());
        let e = live.rollback().await.unwrap_err().to_string();
        assert!(e.starts_with("the mesh member cannot be restored: "), "{e}");
        assert_eq!(mesh.resumes.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn a_mesh_freeze_past_the_budget_is_fatal() {
        let (core, _backend) = start_core();
        let mesh = FakeMember {
            hang: true,
            ..FakeMember::default()
        };
        let fd = api_fd();
        let mut live = Live::with_mesh(&core, Some(&mesh), &fd, member());
        let e = live.freeze(Duration::from_millis(300)).await.err().unwrap();
        assert_eq!(
            e,
            "the mesh member did not freeze within max_freeze_ms (300 ms); its state is unknown"
        );
        assert!(live.rollback().await.is_err());
    }

    #[tokio::test]
    async fn a_core_freeze_past_the_budget_is_thawed_by_the_rollback() {
        let (core, _backend) = start_core();
        let slow = SlowCore {
            core: core.clone(),
            delay: Duration::from_secs(2),
        };
        let mesh = FakeMember::default();
        let fd = api_fd();
        let mut live = Live::with_mesh(&slow, Some(&mesh), &fd, member());
        let e = live.freeze(Duration::from_millis(200)).await.err().unwrap();
        assert_eq!(e, "the core did not freeze within max_freeze_ms (200 ms)");
        assert!(live.core_frozen, "a core that may be frozen must be thawed");
        assert!(live.mesh_frozen.is_none() && live.mesh_lost.is_none());
        assert!(is_frozen(&core).await);
        live.rollback().await.unwrap();
        assert!(!live.core_frozen);
        assert_eq!(mesh.resumes.load(Ordering::SeqCst), 0);
        assert!(!is_frozen(&core).await);
    }

    #[tokio::test]
    async fn the_rollback_restores_what_was_frozen_once() {
        let (core, _backend) = start_core();
        let mesh = FakeMember::default();
        let fd = api_fd();
        let mut live = Live::with_mesh(&core, Some(&mesh), &fd, member());
        let frozen = live.freeze(Duration::from_secs(5)).await.unwrap();
        assert_eq!(live.mesh_frozen, Some(42));
        assert!(live.core_frozen);
        let state = HandoverState::decode(&frozen.blob).unwrap();
        assert_eq!(state.mesh, Some(vec![0, 0, 0, 42]));
        assert_eq!(frozen.fds.len(), 1);
        assert!(is_frozen(&core).await);

        live.rollback().await.unwrap();
        assert_eq!(mesh.resumes.load(Ordering::SeqCst), 1);
        assert!(live.mesh_frozen.is_none() && !live.core_frozen);
        assert!(!is_frozen(&core).await);
        // Nothing is frozen any more: a second rollback restores nothing again.
        live.rollback().await.unwrap();
        assert_eq!(mesh.resumes.load(Ordering::SeqCst), 1);
    }

    /// The metrics listener goes after the API listener, the same socket both times.
    #[tokio::test]
    async fn the_metrics_listener_is_handed_over_after_the_api_listener() {
        let (core, _backend) = start_core();
        let mesh = FakeMember::default();
        let api = api_fd();
        let metrics = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = metrics.local_addr().unwrap();
        let metrics = OwnedFd::from(metrics);
        let mut live =
            Live::with_mesh(&core, Some(&mesh), &api, member()).with_metrics_fd(Some(&metrics));
        let frozen = live.freeze(Duration::from_secs(5)).await.unwrap();
        assert_eq!(frozen.fds.len(), 2);
        let [_, handed]: [OwnedFd; 2] = frozen.fds.try_into().unwrap();
        let adopted = adopt(handed, &addr.to_string(), "metrics").unwrap();
        assert_eq!(adopted.local_addr().unwrap(), addr);
        live.rollback().await.unwrap();
    }

    #[test]
    fn the_api_listener_is_kept_unless_the_bind_address_changed() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let fd = || OwnedFd::from(listener.try_clone().unwrap());
        // Unchanged: the handed-over listener.
        let kept = adopt_listener(fd(), &addr.to_string()).unwrap();
        assert_eq!(kept.local_addr().unwrap(), addr);
        // A host name cannot be compared: kept (with a WARN).
        let kept = adopt_listener(fd(), &format!("localhost:{}", addr.port())).unwrap();
        assert_eq!(kept.local_addr().unwrap(), addr);
        // Changed: the new address is bound.
        let rebound = adopt_listener(fd(), "127.0.0.1:0").unwrap();
        assert_ne!(rebound.local_addr().unwrap(), addr);
        // Changed to one that cannot be bound: the error says why.
        let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let busy = taken.local_addr().unwrap().to_string();
        assert!(adopt_listener(fd(), &busy).is_err());
    }
}
