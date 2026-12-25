//! The driver task (see the crate docs, Tasks): it reads the core's commands, hands each to the runner, sends the
//! tick, flushes the outbox, and freezes or resumes the member for a hot upgrade.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use ircu3_node::config::NodeConfig;
use ircu3_service::runner::Clock;
use ircu3_service::{Connector, NetworkCache, Runner, RunnerHandle, ServiceCore};
use rustworld_mesh::{MeshCommand, MeshUpdate};
use tokio::sync::{Notify, mpsc, oneshot};
use tokio::task::JoinHandle;

use crate::member::Member;
use crate::{FrozenMember, Ircu3Error, ROLLBACK_RELINK, TARGET, outbox};

/// The adapter's tick: outcome time-outs (10 s), the link watch and the ready check.
const TICK: Duration = Duration::from_secs(1);

/// The `Lost` reason when a freeze failed after the runner had stopped: the member is gone for good.
pub const FREEZE_FAILED: &str = "the ircu3 member could not be frozen; the mesh backend stopped";

/// A hot-upgrade request to the driver.
pub(crate) enum Control {
    Freeze(oneshot::Sender<Result<FrozenMember, Ircu3Error>>),
    Resume(Box<FrozenMember>, oneshot::Sender<Result<(), Ircu3Error>>),
}

/// The running ircu3 runner.
pub(crate) struct Running {
    handle: RunnerHandle<Member>,
    run: JoinHandle<Member>,
}

impl Running {
    /// Starts a runner for `member`; with `cache` (a member that joins from a seed) it keeps the network cache
    /// current.
    pub(crate) fn spawn(
        member: Member,
        connector: Arc<dyn Connector>,
        clock: Clock,
        cache: Option<NetworkCache>,
    ) -> Running {
        let mut runner = Runner::with_clock(member, connector, clock);
        if let Some(cache) = cache {
            runner.keep_network_cache(cache);
        }
        let handle = runner.handle();
        let me = handle.clone();
        handle.call(move |m: &mut Member, _| m.set_handle(me));
        let run = tokio::spawn(runner.run(|m: &mut Member, now, event| m.on_event(now, event)));
        Running { handle, run }
    }
}

/// The driver task (see the crate doc). Never awaits the core except through `Sender::reserve` for buffered updates,
/// which runs alongside command handling.
pub(crate) struct Driver {
    commands: mpsc::Receiver<MeshCommand>,
    outbox: Arc<outbox::Shared>,
    /// The member's node config, for a restore in place.
    node: NodeConfig,
    connector: Arc<dyn Connector>,
    /// The network cache the runners keep current, for a member that joins from a seed.
    cache: Option<NetworkCache>,
    /// The running member's clock.
    clock: Clock,
    /// `None` while frozen (or once the member is gone).
    running: Option<Running>,
    /// The adapter's state while frozen.
    frozen: Option<crate::member::Adapter>,
    /// Commands that came while frozen, for the runner after a resume.
    deferred: VecDeque<MeshCommand>,
    /// A freeze failed after the runner stopped: the member is gone and the driver stops.
    dead: bool,
}

impl Driver {
    pub(crate) fn new(
        commands: mpsc::Receiver<MeshCommand>,
        outbox: Arc<outbox::Shared>,
        node: NodeConfig,
        connector: Arc<dyn Connector>,
        cache: Option<NetworkCache>,
        clock: Clock,
        running: Running,
    ) -> Driver {
        Driver {
            commands,
            outbox,
            node,
            connector,
            cache,
            clock,
            running: Some(running),
            frozen: None,
            deferred: VecDeque::new(),
            dead: false,
        }
    }

    pub(crate) async fn run(
        mut self,
        mut control: mpsc::Receiver<Control>,
        tx: mpsc::Sender<MeshUpdate>,
        stop: Arc<Notify>,
    ) {
        let outbox = self.outbox.clone();
        let mut tick = tokio::time::interval(TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut stopping = false;
        let mut control_open = true;
        loop {
            let has_pending = outbox.has_pending();
            if stopping && !has_pending {
                break;
            }
            let running = self.running.is_some();
            tokio::select! {
                permit = tx.reserve(), if has_pending => match permit {
                    Ok(permit) => outbox.flush(permit),
                    Err(_) => break,
                },
                command = self.commands.recv(), if !stopping => match command {
                    Some(command) if running => stopping = self.command(command),
                    Some(command) => self.deferred.push_back(command),
                    None => {
                        stopping = true;
                        self.shut_down_runner();
                    }
                },
                request = control.recv(), if !stopping && control_open => match request {
                    Some(Control::Freeze(reply)) => {
                        let _ = reply.send(self.freeze().await);
                        stopping |= self.dead;
                    }
                    Some(Control::Resume(frozen, reply)) => {
                        let resumed = self.resume(*frozen);
                        let ok = resumed.is_ok();
                        let _ = reply.send(resumed);
                        if ok {
                            for command in std::mem::take(&mut self.deferred) {
                                stopping |= self.command(command);
                            }
                        }
                    }
                    None => control_open = false,
                },
                _ = tick.tick(), if !stopping && running => {
                    self.with_runner(|r| r.handle.call(|m: &mut Member, now| m.tick(now)));
                }
                () = stop.notified(), if !stopping => {
                    stopping = true;
                    self.shut_down_runner();
                }
                () = outbox.wake.notified() => {}
            }
        }
        outbox.close();
        drop(tx);
        // The runner returns the member (and with it the core) once it handled the stop; nothing more is sent.
        if let Some(r) = self.running.take() {
            let _ = r.run.await;
        }
    }

    fn with_runner(&self, f: impl FnOnce(&Running)) {
        if let Some(r) = &self.running {
            f(r);
        }
    }

    /// Hands `command` to the running member; on `Shutdown` stops the runner and returns true (stopping).
    fn command(&self, command: MeshCommand) -> bool {
        if let MeshCommand::Shutdown { reason } = &command {
            tracing::info!(target: TARGET, %reason, "ircu3 mesh backend shutting down");
            // Submissions still pending get no outcome, on purpose: the core is shutting down.
            self.shut_down_runner();
            return true;
        }
        self.with_runner(|r| {
            r.handle
                .call(move |m: &mut Member, now| m.command(now, command))
        });
        false
    }

    /// The member leaves the network: the runner says goodbye on its links (`Frame::Bye`), so its neighbours split it
    /// off at once instead of after their stage 2 timer, then stops. A hot upgrade stops it silently instead
    /// ([`Self::freeze`]): the member goes on in its successor.
    fn shut_down_runner(&self) {
        self.with_runner(|r| r.handle.shutdown());
    }

    /// Stops the runner and freezes the member (see [`crate::Ircu3Status::freeze`]). A failure once the runner has
    /// stopped leaves no member to go on with: the driver stops for good ([`Self::lost`]).
    async fn freeze(&mut self) -> Result<FrozenMember, Ircu3Error> {
        let Some(running) = self.running.take() else {
            return Err(Ircu3Error::Handover(
                "the ircu3 member is frozen already".into(),
            ));
        };
        // What the core queued before it froze goes to ircu3 first; the runner takes its calls in order, before the
        // stop.
        while let Ok(command) = self.commands.try_recv() {
            match command {
                MeshCommand::Shutdown { .. } => self.deferred.push_back(command),
                command => running
                    .handle
                    .call(move |m: &mut Member, now| m.command(now, command)),
            }
        }
        running.handle.stop();
        let member = match running.run.await {
            Ok(member) => member,
            Err(e) => return Err(self.lost(format!("the ircu3 runner failed while stopping: {e}"))),
        };
        let (core, adapter) = member.into_parts();
        match core.freeze(self.clock.now()) {
            Ok(frozen) => {
                self.frozen = Some(adapter);
                tracing::info!(target: TARGET, links = frozen.links.len(), "ircu3 member frozen");
                Ok(FrozenMember(frozen))
            }
            Err(e) => Err(self.lost(format!("freezing the ircu3 member: {e}"))),
        }
    }

    /// The member is gone (a freeze failed after the runner stopped): the core is told `Lost`, the commands waiting
    /// for a resume are dropped, and the driver stops, closing the update channel once `Lost` is delivered.
    fn lost(&mut self, error: String) -> Ircu3Error {
        tracing::error!(target: TARGET, %error, "the ircu3 member is lost; the mesh backend stops");
        self.outbox.push(MeshUpdate::Lost {
            reason: FREEZE_FAILED.to_string(),
        });
        self.deferred.clear();
        self.dead = true;
        Ircu3Error::Handover(error)
    }

    /// Restores the frozen member in place (see [`crate::Ircu3Status::resume`]).
    fn resume(&mut self, frozen: FrozenMember) -> Result<(), Ircu3Error> {
        if self.frozen.is_none() {
            return Err(Ircu3Error::Handover(
                "the ircu3 member is not frozen".into(),
            ));
        }
        let clock = frozen.0.resume_clock();
        let mut core = ServiceCore::restore(frozen.0, self.node.clone(), clock.now())
            .map_err(|e| Ircu3Error::Handover(format!("restoring the ircu3 member: {e}")))?;
        crate::set_member_version(&mut core);
        let Some(mut adapter) = self.frozen.take() else {
            return Err(Ircu3Error::Handover(
                "the ircu3 member is not frozen".into(),
            ));
        };
        adapter.resumed(ROLLBACK_RELINK);
        self.clock = clock;
        self.running = Some(Running::spawn(
            Member::new(core, adapter),
            self.connector.clone(),
            clock,
            self.cache.clone(),
        ));
        tracing::info!(target: TARGET, "ircu3 member resumed in place; redialling the hubs");
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::collections::BTreeSet;
    use std::sync::RwLock;

    use ircu3_node::config::{LinkSpec, Member as NetMember, NetworkConfig, Role};
    use ircu3_service::runner::{BoxFuture, BoxStream};
    use ircu3_service::types::{Incarnation, ServerId as IrcServerId};

    use super::*;
    use crate::member::Adapter;

    /// Never links: every dial fails.
    struct NoLinks;

    impl Connector for NoLinks {
        fn connect(
            &self,
            _peer: &NetMember,
            _address: &str,
        ) -> BoxFuture<std::io::Result<BoxStream>> {
            Box::pin(async { Err(std::io::Error::other("no links in this test")) })
        }
    }

    /// The member reports RustWorld's version to the network, not the ircu3 library's.
    #[test]
    fn the_member_reports_rustworld_s_version() {
        let mut core = ServiceCore::new(node(), Incarnation(1), Clock::new().now());
        crate::set_member_version(&mut core);
        assert_eq!(core.version(), crate::MEMBER_VERSION);
        assert!(crate::MEMBER_VERSION.starts_with("rustworld-"));
    }

    fn node() -> NodeConfig {
        let net = NetworkConfig {
            name: "testnet".into(),
            casemapping: "rfc1459".into(),
            members: vec![
                NetMember {
                    name: "h1".into(),
                    id: IrcServerId(1),
                    role: Role::Hub,
                    address: Some("h1:7000".into()),
                    cert_sha256: vec!["1".repeat(64)],
                    key_sha256: Vec::new(),
                    votes: None,
                    client_address: None,
                },
                NetMember {
                    name: "x".into(),
                    id: IrcServerId(9),
                    role: Role::Service,
                    address: None,
                    cert_sha256: vec!["9".repeat(64)],
                    key_sha256: Vec::new(),
                    votes: None,
                    client_address: None,
                },
            ],
            links: vec![LinkSpec {
                a: "x".into(),
                b: "h1".into(),
            }],
        };
        NodeConfig::with_defaults("x", IrcServerId(9), net)
    }

    /// A runner that fails (panics) while running: the freeze cannot get the member back.
    #[tokio::test]
    async fn a_failed_freeze_loses_the_member_and_stops_the_driver() {
        let (update_tx, mut updates) = mpsc::channel(16);
        let (command_tx, command_rx) = mpsc::channel(16);
        let (control_tx, control_rx) = mpsc::channel(1);
        let outbox = Arc::new(outbox::Shared::new(update_tx.clone()));
        let stop = Arc::new(Notify::new());
        let adapter = Adapter::new(
            outbox.clone(),
            Arc::new(RwLock::new(None)),
            BTreeSet::new(),
            stop.clone(),
        );
        let clock = Clock::new();
        let core = ServiceCore::new(node(), Incarnation(1), clock.now());
        let connector: Arc<dyn Connector> = Arc::new(NoLinks);
        let running = Running::spawn(Member::new(core, adapter), connector.clone(), clock, None);
        running
            .handle
            .call(|_: &mut Member, _| panic!("the runner fails (injected by the test)"));
        let driver = Driver::new(command_rx, outbox, node(), connector, None, clock, running);
        let task = tokio::spawn(driver.run(control_rx, update_tx, stop));

        let (reply, rx) = oneshot::channel();
        control_tx.send(Control::Freeze(reply)).await.unwrap();
        let e = rx.await.unwrap().unwrap_err().to_string();
        assert!(e.contains("the ircu3 runner failed while stopping"), "{e}");

        // The core is told the member is gone, then the update channel closes.
        let wait = Duration::from_secs(10);
        match tokio::time::timeout(wait, updates.recv()).await.unwrap() {
            Some(MeshUpdate::Lost { reason }) => assert_eq!(reason, FREEZE_FAILED),
            other => panic!("expected Lost, got {other:?}"),
        }
        assert!(
            tokio::time::timeout(wait, updates.recv())
                .await
                .unwrap()
                .is_none()
        );
        tokio::time::timeout(wait, task).await.unwrap().unwrap();
        // Nothing takes commands or a resume any more.
        assert!(
            command_tx
                .send(MeshCommand::Shutdown { reason: "x".into() })
                .await
                .is_err()
        );
        assert!(control_tx.is_closed());
    }
}
